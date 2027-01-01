//! Ratatui rendering for the opencode-rs terminal workbench.
//!
//! Layout (top to bottom):
//!
//! ```text
//! ◆ opencode-rs  [BUILD]  model  tok 1.2k  $0.0042  │  workspace · title   ● ready
//! ── scrollable transcript: user / assistant markdown / reasoning / tool cards ──
//! ╭─ ◆ prompt ────────────────────────────────────────────────────────────────╮
//! │ composer text, cursor, slash/@ popups anchored above this box             │
//! ╰────────────────────────────────────────────────────────────────────────────╯
//!  Tab  mode ·  Enter  send ·  Ctrl+N  new ·  Ctrl+L  sessions ·  ?  help
//! ```
//!
//! Everything is drawn through [`draw`], which takes `&AppState` and is
//! deterministic for use with `ratatui::backend::TestBackend`. Overlays
//! (permission modal, model picker, session switcher, help) are centered and
//! drawn last with `Clear` beneath them so they never bleed background text.

use std::time::Instant;

use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

use opencode_core::event::TurnStopReason;
use opencode_core::mode::AgentMode;
use opencode_core::permission::engine::requires_one_time_consent;
use opencode_core::permission::{PermissionAction, PermissionDecision, PermissionRequest};
use opencode_core::todo::TodoStatus;

use super::app::paste_pointer::Targets as ComposerTargets;
use super::app::slash_pointer::Labels as CompletionLabels;
use crate::tui::clipboard::selection::Projection as TextProjection;
use crate::tui::completions::{BuiltinCommand, FileMatch, MAX_COMPLETION_ITEMS};
use crate::tui::display::Setting;
use crate::tui::file_search::PathPage;
use crate::tui::input::{EDIT_BINDINGS, KEY_BINDINGS};
use crate::tui::markdown::{
    self, char_display_width, render_diff_with, render_markdown_with, render_text_block,
    truncate_display, WrapMode,
};
use crate::tui::sessions::{
    format_session_age, session_display_title, session_subtree_ids, SessionAction,
    SessionTitleEditor,
};
use crate::tui::state::scrollbar::{Track, THUMB};
use crate::tui::state::{
    AppState, HelpScroll, NoticeKind, Overlay, PermissionModal, PermissionViewport, QuestionModal,
    QuestionPage, SecretModal, ToolCard, ToolStatus, TranscriptEntry, UserShell, MAX_COMPOSER_ROWS,
};
use crate::tui::theme::Theme;

mod approvals;
mod aside;
mod attachment_review;
pub(super) mod background_report;
mod checkout;
mod compact_prompts;
pub(super) mod credentials;
mod diagnostics;
mod diff;
mod excerpt;
mod export;
pub(super) mod failure;
mod file_paths;
mod fork;
mod goal;
pub(super) mod graphics;
mod highlights;
pub(super) mod jobs;
mod keymap;
mod mcp;
mod mcp_prompt;
mod media;
mod models;
mod move_session;
mod palette;
mod permission_feedback;
mod permission_rule;
mod prompt_parts;
mod proposal;
mod reference;
mod review_chat;
mod saved_search;
mod session_images;
mod session_pointer;
mod session_settings;
mod settings;
mod sidebar;
mod stash;
mod stats;
mod steers;
pub(super) mod tab_picker;
pub(super) mod tab_strip;
mod timeline;
mod todos;
mod tool_header;
mod tool_output;
mod turn_tokens;
mod update;
mod usage;
mod workers;
mod workspace_chats;
mod workspace_paths;
mod workspace_pointer;

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const MAX_TOOL_OUTPUT_LINES: usize = 40;
const STOPPED_SHELL_LINES: usize = 10;
const MAX_COMPACTION_LINES: usize = 16;

/// Render one complete frame of the TUI.
pub fn draw(frame: &mut Frame, state: &AppState) {
    if matches!(state.overlay, Overlay::AttachmentReview(_)) && state.prompt_available() {
        frame.render_widget(Clear, frame.area());
    } else if let Some(menu) = state.displayed_tool_output() {
        tool_output::draw(frame, &mut menu.clone());
    } else if let Some(menu) = state.visible_turn_redo() {
        timeline::draw_redo(frame, menu);
    } else if matches!(state.overlay, Overlay::PendingSteers(_)) && state.prompt_available() {
        steers::draw(frame, state);
    } else if let Some((review, prompt)) = state.displayed_queue_steer() {
        draw_queue_steer(frame, state, review, prompt);
    } else if let Some(review) = state.visible_timeline_review() {
        timeline::draw(frame, review);
    } else if let Some(menu) = state.displayed_directory_copy() {
        directory_copy(frame, menu);
    } else if let Some(menu) = state.displayed_goal() {
        goal::draw(frame, menu, state.view.mouse_capture);
    } else if let Some(menu) = state.displayed_aside() {
        aside::draw(frame, menu, state.directory_blurred, &state.keymap);
    } else if let Overlay::Update(menu) = &state.overlay {
        update::draw(frame, menu);
    } else if let Some(menu) = state.displayed_approvals() {
        approvals::draw(frame, menu);
    } else if let Some(menu) = state.displayed_handoffs() {
        session_settings::draw(frame, menu);
    } else if let Some(menu) = state.displayed_diff() {
        let theme = Theme::default();
        let (review, _) = review_chat::draw(frame, state, menu, &theme);
        diff::draw(frame, review, menu, &theme, state.tab_idle(), &state.keymap);
    } else if super::debug::draw(frame, state).is_none() && todos::draw(frame, state).is_none() {
        draw_frame(frame, state, false);
    }
    state.finish_colors(frame);
}

/// Resolve a jump only after the frame is laid out. The next wheel event and
/// PageUp/PageDown can use ordinary scroll offsets regardless of wrapping.
pub(super) fn draw_interactive(frame: &mut Frame, state: &mut AppState) {
    state.find_ask = None;
    state.painted_session_choice = None;
    state.exit_frame = None;
    if let Overlay::Fast(review) = &mut state.overlay {
        review.invalidate();
    }
    state.retire_changed_queue();
    let start = Instant::now();
    let previous_workers = match &mut state.overlay {
        Overlay::Workers(menu) => menu.pointer.frame.take(),
        _ => None,
    };
    let previous_jobs = match &mut state.overlay {
        Overlay::Jobs(menu) => menu.pointer.frame.take(),
        _ => None,
    };
    let previous_palette = state.palette_pointer.frame.take();
    let previous_agent = state
        .agent_menu
        .as_deref_mut()
        .and_then(|menu| menu.pointer.frame.take());
    let terminal = draw_active_screen(frame, state);
    if let Some(menu) = state.agent_menu.as_deref_mut() {
        menu.pointer.finish_frame(previous_agent);
    }
    state.palette_pointer.finish_frame(previous_palette);
    if let Overlay::Jobs(menu) = &mut state.overlay {
        menu.pointer.finish_frame(previous_jobs);
    }
    if let Overlay::Workers(menu) = &mut state.overlay {
        menu.pointer.finish_frame(previous_workers);
    }
    // Apply monochrome to every cell. Color modes leave the embedded
    // terminal's palette and ANSI attributes up to the running program.
    let mono = state.monochrome();
    if terminal {
        state.terminals.sync_menu_keys(&state.keymap);
    }
    if terminal && mono {
        state.terminals.paint(frame, true);
    }
    state.finish_colors(frame);
    if terminal && !mono {
        state.terminals.paint(frame, false);
    }
    composer::clear_released_cells(frame.buffer_mut(), state);
    state.debug.painted(start.elapsed());
    state.finish_sidebar_frame();
    // A covering modal or a different screen also consumes this frame.
    state.collapsed_activity = None;
}

/// Returns whether to draw a terminal pane on top of this frame.
fn draw_active_screen(frame: &mut Frame, state: &mut AppState) -> bool {
    state.sidebar.dock = None;
    if let Overlay::Queue(menu) = &mut state.overlay {
        menu.pointer = None;
    }
    if let Overlay::Palette(menu) = &mut state.overlay {
        if let Some(review) = &mut menu.review {
            review.screen = None;
        }
    }
    // Keep only the invoking viewport while a palette is open. Its own
    // selected label must be fully painted again on every frame.
    if matches!(state.overlay, Overlay::Palette(_))
        && state
            .transcript_palette
            .as_ref()
            .is_some_and(|target| target.screen == frame.area().as_size() && target.current(state))
    {
        if let Some(target) = state.transcript_palette.as_mut() {
            target.reviewed = None;
        }
    } else {
        state.transcript_palette = None;
    }
    if let Some(images) = &mut state.prompt_images {
        images.drawn.clear();
    }
    // Every private overlay, early return and hidden strip retires the
    // clock unless this draw actually paints a running tab.
    let prior_spinner = state.tabs.spinner.due.take();
    let prior_goal = state.goal_hint.take();
    let mut prior_sidebar = state.sidebar.panel.take();
    let mut prior_meter = state.sidebar.meter.take();
    state.tab_pointer.tooltip = None;
    if let Some(banner) = &mut state.failure {
        banner.painted = None;
    }
    state.emoji_cells.area = Rect::default();
    state.composer_targets = None;
    if let Overlay::ChatCopy(menu) = &mut state.overlay {
        menu.screen = None;
    }
    state.note_barrier = false;
    state.check_pip(frame.area().as_size());
    if state.permission_note.is_some() {
        state.tab_pointer.clear();
        permission_feedback::draw(frame, state);
        return false;
    }
    if state.terminals.exclusive(frame.area()) {
        state.tab_pointer.clear();
        return true;
    }
    if matches!(state.overlay, Overlay::Navigation { .. }) {
        if super::find::active(state) && state.keymap.find_enter_cycles() {
            // Tab is a new way to commit a search result. Bind it to
            // this exact painted hit and screen, as with paged results.
            state.navigation_page.get_or_insert_with(Default::default);
        }
        if let Some(page) = &mut state.navigation_page {
            page.reset();
        }
    } else {
        state.navigation_page = None;
    }
    let prior_picker = state.tabs.picker.take();
    if let Some(picker) = &prior_picker {
        picker.apply_wheel(state, frame.area().as_size());
    }
    let fits = frame.area().width >= 24 && frame.area().height >= 8;
    if fits && !state.paging_chats {
        state.tabs.button_barrier = false;
    }
    if state.picker_barrier
        && !state.overlay.is_modal()
        && (state.prompt_available()
            || state.user_shell == UserShell::Editing
                && state.overlay.is_none()
                && !state.busy
                && !state.cancelling
                && state.pending_permission.is_none()
                && state.permission_backlog.is_empty()
                && state.pending_question.is_none()
                && state.question_backlog.is_empty()
                && state.pending_secret.is_none()
                && state.secret_backlog.is_empty())
        && frame.area().width >= 24
        && frame.area().height >= 8
    {
        state.picker_barrier = false;
    }
    // Early returns for other screens revoke the old question viewport.
    if state.overlay.is_none() && state.prompt_available() {
        state.history_barrier = false;
        if frame.area().width >= 24 && frame.area().height >= 8 {
            state.clipboard_barrier = false;
            state.context_painted();
        }
    }
    state.enable_question_tabs();
    state.queue_labels = Default::default();
    state.background_hint = None;
    state.completion_labels = None;
    let prior_latest = state.latest_pointer.take();
    let prior_directory = state.directory_pointer.take();
    let prior_question = state.question_page.take();
    let prior_pointer = std::mem::take(&mut state.question_pointer);
    let prior_tools = state.tool_pointer.take();
    state.tab_mention = None;
    state.tabs.action_frame = None;
    if !matches!(state.overlay, Overlay::Tabs { closed: false, .. }) {
        state.tabs.rename = None;
    }
    state.tabs.memory_frame = None;
    if let Some(link) = &mut state.tab_link {
        link.screen = None;
    }
    state.activity_target = None;
    if state
        .open_activity
        .as_ref()
        .is_some_and(|target| target.screen != frame.area().as_size())
    {
        state.close_activity();
    }
    state.painted_tool = None;
    state.painted_delete = None;
    if state.current_saved_search().is_none() {
        state.saved_search = None;
    } else if let Some(panel) = &mut state.saved_search {
        panel.painted = false;
    }
    if let Some(menu) = &mut state.agent_menu {
        menu.painted = false;
    }
    if !state.selectable_chat() {
        state.selection.clear();
    }
    if !state.tab_pointer_ready() {
        state.tab_pointer.clear();
    }
    if !state.accepts_scrollbar() {
        state.scrollbar_input = None;
    }
    // A palette keeps the invoking frame's target, never a row newly
    // exposed behind the palette. Every other screen revokes it.
    if !matches!(state.overlay, Overlay::Palette(_)) {
        state.output_target = None;
    }
    if matches!(state.overlay, Overlay::ToolOutput(_)) {
        if state.displayed_tool_output().is_none() {
            state.close_overlay();
            state.suppress_repeat = true;
        } else if let Overlay::ToolOutput(menu) = &mut state.overlay {
            tool_output::draw(frame, menu);
            return false;
        }
    }
    if let Some(menu) = state.visible_turn_redo() {
        let page = timeline::draw_redo(frame, menu);
        if let Overlay::TurnRedo(menu) = &mut state.overlay {
            if let Some(page) = page {
                menu.page = page;
                menu.screen = Some(frame.area().as_size());
            } else {
                menu.reset();
            }
        }
        return false;
    }
    if let Overlay::TurnRedo(menu) = &mut state.overlay {
        menu.reset();
    }
    if matches!(state.overlay, Overlay::PendingSteers(_)) && state.prompt_available() {
        let page = steers::draw(frame, state);
        if let Overlay::PendingSteers(menu) = &mut state.overlay {
            if let Some(page) = page {
                menu.page = page;
                menu.screen = Some(frame.area().as_size());
            } else {
                menu.invalidate();
            }
        }
        return false;
    }
    if let Some((review, prompt)) = state.displayed_queue_steer() {
        let page = draw_queue_steer(frame, state, review, prompt);
        if let Overlay::Queue(menu) = &mut state.overlay {
            if let Some(review) = &mut menu.review {
                review.visible = page.is_some();
                review.page = page.unwrap_or_default();
            }
        }
        return false;
    }
    if matches!(&state.overlay,Overlay::Queue(menu) if menu.review.is_some()) {
        state.reject_queue_steer(super::queue::STALE);
    }
    let timeline = state
        .visible_timeline_review()
        .map(|review| timeline::draw(frame, review));
    if let Some(menu) = state.timeline_menu_mut() {
        menu.painted = None;
        if let Some(review) = &mut menu.review {
            menu.pointer.bind(None);
            match timeline.as_ref() {
                Some(Some(page)) => {
                    review.page = page.clone();
                    review.screen = Some(frame.area().as_size());
                    review.visible = true;
                }
                Some(None) => review.reset(),
                None => {
                    menu.review = None;
                    menu.revision = None;
                    menu.allowed.clear();
                }
            }
        }
    }
    if timeline.is_some() {
        return false;
    }
    if let Overlay::AttachmentReview(menu) = &state.overlay {
        let ready = state.prompt_available();
        let current = ready && menu.current(state);
        let painted = ready && attachment_review::draw(frame, current.then_some(menu));
        if let Overlay::AttachmentReview(menu) = &mut state.overlay {
            if current {
                menu.screen = painted.then(|| frame.area().as_size());
            } else {
                menu.block();
            }
        }
        if ready {
            return false;
        }
    }
    if state.prompt_available() {
        if let Overlay::ChatCopy(menu) = &mut state.overlay {
            if chat_copy(frame, menu) {
                menu.screen = Some(frame.area().as_size());
            }
            return false;
        }
    }
    let directory = state
        .displayed_directory_copy()
        .map(|menu| directory_copy(frame, menu));
    if let Overlay::DirectoryCopy(menu) = &mut state.overlay {
        if let Some(extras) = directory.flatten() {
            menu.painted(frame.area().as_size(), extras);
        } else {
            menu.disarm();
        }
    }
    if directory.is_some() {
        return false;
    }
    if let Some(menu) = state.displayed_goal() {
        let paint = goal::draw(frame, menu, state.view.mouse_capture);
        if let Overlay::Goal(menu) = &mut state.overlay {
            menu.paint = paint;
        }
        return false;
    }
    if let Overlay::Goal(menu) = &mut state.overlay {
        menu.invalidate();
    }
    if let Some(menu) = state.displayed_aside() {
        let paint = aside::draw(frame, menu, state.directory_blurred, &state.keymap);
        if let Overlay::Aside(menu) = &mut state.overlay {
            menu.paint = paint;
        }
        return false;
    }
    if let Overlay::Aside(menu) = &mut state.overlay {
        menu.invalidate();
    }
    if let Overlay::Update(menu) = &mut state.overlay {
        let complete = update::draw(frame, menu);
        menu.painted(frame.area().as_size(), complete);
        return false;
    }
    if matches!(state.overlay, Overlay::Approvals(_)) {
        let complete = state
            .displayed_approvals()
            .map(|menu| approvals::draw(frame, menu));
        if let Some(complete) = complete {
            if let Overlay::Approvals(menu) = &mut state.overlay {
                menu.painted(complete);
            }
        } else {
            if let Overlay::Approvals(menu) = &mut state.overlay {
                menu.disarm();
            }
            frame.render_widget(
                Paragraph::new("Review expired or interrupted · Esc Close"),
                frame.area(),
            );
        }
        return false;
    }
    let handoffs = state
        .displayed_handoffs()
        .map(|menu| session_settings::draw(frame, menu));
    if let Overlay::Handoffs(menu) = &mut state.overlay {
        if handoffs == Some(true) {
            menu.visible = true;
        } else {
            menu.disarm();
        }
    }
    if handoffs.is_some() {
        return false;
    }
    if let Some(layout) = super::debug::draw(frame, state) {
        if let Overlay::Debug(view) = &mut state.overlay {
            view.rendered(layout);
        }
    } else if let Some(layout) = todos::draw(frame, state) {
        if let Overlay::Todos(menu) = &mut state.overlay {
            menu.layout = layout;
        }
    } else {
        draw_chat(
            frame,
            state,
            prior_question,
            prior_latest,
            prior_directory,
            prior_spinner,
            prior_goal,
        );
        if let Some(picker) = &mut state.tabs.picker {
            picker.keep_press(prior_picker);
            if picker.workspace_press.is_some() {
                state.await_picker_frame();
            }
        }
        if let (Some(panel), Some(previous)) = (&mut state.sidebar.panel, prior_sidebar.as_mut()) {
            panel.redraw(previous);
        }
        if let (Some(meter), Some(previous)) = (&mut state.sidebar.meter, prior_meter.as_mut()) {
            meter.redraw(previous);
        }
        if let Some(tools) = &mut state.tool_pointer {
            tools.keep_press(prior_tools);
        }
        if prior_question.is_some() && prior_question == state.question_page {
            state.question_pointer.keep_press(prior_pointer);
        }
        return state.terminals.visible();
    }
    false
}

fn draw_chat(
    frame: &mut Frame,
    state: &mut AppState,
    prior_question: Option<QuestionPage>,
    prior_latest: Option<Box<super::display::Latest>>,
    prior_directory: Option<Box<super::clipboard::DirectoryPointer>>,
    prior_spinner: Option<Instant>,
    prior_goal: Option<super::goal::Hint>,
) {
    state.prepare_permission_frame();
    // A very small viewport falls back to a borderless prompt at full width.
    let area = state.terminals.chat_area(frame.area());
    state.check_lookup_screen(area.as_size());
    let borderless = area.width < 4
        || (!compact_prompt(state) && area.height < 4 + u16::from(show_footer(state)));
    state.composer_width = usize::from(if borderless {
        area.width.max(1)
    } else {
        area.width - 2
    });
    if matches!(state.overlay, Overlay::Tabs { .. }) {
        let visible = state.tab_switch_ready() && tab_picker_fits(area);
        let current_link = state
            .tab_link
            .as_deref()
            .filter(|link| !link.choices.is_empty())
            .map(|link| reply_label(state, link.destination, area).is_some());
        if let Overlay::Tabs {
            matches,
            selected,
            painted,
            query,
            filter_rejected,
            ..
        } = &mut state.overlay
        {
            *painted = matches.get(*selected).copied().filter(|_| {
                !*filter_rejected
                    && visible
                    && current_link != Some(false)
                    && tab_query_fits(area, query)
            });
            if painted.is_some() && *painted == super::sessions::literal_id(query) {
                state
                    .tab_lookup_ticket
                    .get_or_insert_with(uuid::Uuid::new_v4);
            } else {
                state.tab_lookup_ticket = None;
            }
        }
        state.tabs.action_frame = super::tabs::ActionFrame::capture(state, area.as_size());
        if state.tabs.rename.is_none() {
            state.tab_mention = super::tabs::Mention::capture(state, area.as_size());
        }
        if let Some(link) = &mut state.tab_link {
            link.screen = visible.then(|| area.as_size());
        }
    }
    let shortcuts_available = state.prompt_available() && !state.selection.active();
    let labels = matches!(state.overlay, Overlay::Settings(_))
        .then(|| super::display::settings::Labels::new(state));
    if let (Overlay::Settings(menu), Some(labels)) = (&mut state.overlay, labels) {
        menu.refresh(labels);
        if menu.shortcuts.is_some() && !shortcuts_available {
            menu.interrupt_keys();
        }
        menu.visible = state.pending_permission.is_none()
            && state.pending_question.is_none()
            && state.pending_secret.is_none()
            && ((menu.shortcuts.is_none() && menu.themes.is_none()) || shortcuts_available)
            && settings::fits(area, menu, state.view);
        menu.key_screen = (menu.visible && (menu.shortcuts.is_some() || menu.themes.is_some()))
            .then(|| frame.area().as_size());
    }
    // Require the actual setting, value and project-specific explanation.
    // A cramped F3 shows fewer rows and can clip the hint completely.
    if area.width >= 48 && area.height >= 10 {
        state.tabs.memory_frame = state.tab_setting_frame(area.as_size());
    }
    let visible_model =
        matches!(state.overlay, Overlay::Model { .. }) && models::ready(area, state);
    let picker = visible_model && state.model_menu.gateway.is_none();
    let named = picker && models::named_label(area, state).is_some();
    state.paint_model_effort(frame.area().as_size(), visible_model, named);
    let target = picker
        .then(|| models::pointer_frame(area, frame.area().as_size(), state))
        .flatten();
    state.model_menu.pointer.paint(target);
    if matches!(state.overlay, Overlay::Credentials(_)) {
        let owner = state.credential_owner();
        if let Overlay::Credentials(form) = &mut state.overlay {
            form.visible = owner && credentials::fits(area, form);
        }
    }
    if let Overlay::Highlights(menu) = &mut state.overlay {
        highlights::layout(menu, area);
    }
    let stats_graphics = !state.monochrome();
    if let Overlay::Stats(menu) = &mut state.overlay {
        if state.pending_permission.is_none()
            && state.pending_question.is_none()
            && state.pending_secret.is_none()
        {
            let (page, limit) = stats::draw(frame, menu, &Theme::default(), stats_graphics);
            menu.layout(page, limit);
            return;
        }
    }
    let allow_chat = state.tab_idle() && state.worker_parent.is_none();
    let draft_ready = allow_chat && state.stash_available() && !state.draft_picker_blurred();
    state.project_drafts(stash::preview_width(area));
    let current =
        matches!(&state.overlay, Overlay::SavedDrafts(panel) if state.memory_read_current(panel));
    if let Overlay::SavedDrafts(panel) = &mut state.overlay {
        let ready = current && draft_ready && state.session_id == Some(panel.session);
        stash::prepare(
            area,
            frame.area().as_size(),
            panel,
            state.transcript_epoch,
            ready,
        );
    }
    let checkout_ready = state.can_create_checkout();
    if let Overlay::Workspaces(menu) = &mut state.overlay {
        if let Some(form) = menu.checkout.as_mut() {
            form.visible = checkout_ready
                && state.session_id == Some(menu.session)
                && if let Some(removal) = &form.removal {
                    allow_chat && form.error.is_none() && checkout::remove::fits(area, removal)
                } else {
                    form.review
                        .as_ref()
                        .is_some_and(|review| checkout::fits(area, review))
                };
        }
        let owns = allow_chat && state.session_id == Some(menu.session);
        let browsing = owns && menu.checkout.is_none() && menu.review.is_none();
        menu.visible_chat = if browsing && menu.list.is_chats() {
            workspace_chats::visible(area, menu)
        } else {
            None
        };
        if menu.visible_chat.is_some() && menu.visible_chat == menu.reviewed_id() {
            menu.lookup_ticket.get_or_insert_with(uuid::Uuid::new_v4);
        } else {
            menu.lookup_ticket = None;
        }
        let folder = if browsing && !menu.list.is_chats() && workspace_paths::fits(area, menu) {
            menu.selection()
        } else {
            None
        };
        if menu.visible_folder.as_deref() != folder {
            menu.visible_folder = folder.cloned().map(Box::new);
        }
        if let Some(review) = menu.review.as_mut() {
            review.visible = owns && move_session::fits(area, review);
        }
    }
    let prompt_idle = state.tab_idle() && state.worker_parent.is_none();
    if let Overlay::McpPrompt(menu) = &mut state.overlay {
        let eligible = prompt_idle
            && !state.directory_blurred
            && state.session_id == Some(menu.session)
            && state.transcript_epoch == menu.epoch;
        mcp_prompt::prepare(area, menu, eligible);
    }
    let mcp_ready = prompt_idle
        && !state.directory_blurred
        && matches!(&state.overlay, Overlay::Mcp(menu) if menu.same_status_owner(state));
    if let Overlay::Mcp(menu) = &mut state.overlay {
        mcp::prepare(area, menu, mcp_ready);
    }
    if let Overlay::Lineage(menu) = &mut state.overlay {
        menu.prepare(
            frame.area(),
            state.pending_permission.is_none()
                && state.pending_question.is_none()
                && state.pending_secret.is_none(),
        );
    }
    if let Overlay::Fork(menu) = &mut state.overlay {
        fork::prepare(
            area,
            menu,
            state.pending_permission.is_none()
                && state.pending_question.is_none()
                && state.pending_secret.is_none(),
        );
    }
    if let Overlay::Export(menu) = &mut state.overlay {
        export::prepare(
            area,
            frame.area().as_size(),
            menu,
            state.pending_permission.is_none()
                && state.pending_question.is_none()
                && state.pending_secret.is_none(),
        );
    }
    let bounds = permission_bounds(area, state.permission_fullscreen());
    if matches!(&state.overlay, Overlay::Excerpt(review) if review.find.is_some()) {
        state.check_excerpt_find();
    }
    if let Overlay::Excerpt(review) = &mut state.overlay {
        let clear = state.pending_question.is_none() && state.pending_secret.is_none();
        excerpt::prepare(area, review, clear && state.pending_permission.is_none());
        review.grant_visible = state
            .pending_permission
            .as_ref()
            .filter(|modal| {
                clear
                    && matches!(review.phase, super::excerpt::Phase::Reading)
                    && modal.request.action == PermissionAction::Read
                    && modal.request.session_id == review.ticket.session
                    && area.width >= 26
                    && area.height >= 8
                    && modal.answered.is_none()
                    && permission_content(
                        &modal.request,
                        None,
                        usize::from(bounds.width.saturating_sub(2)),
                        false,
                        &Theme::default(),
                        Default::default(),
                    )
                    .len()
                        <= usize::from(bounds.height.saturating_sub(2))
            })
            .map(|modal| modal.request.id);
    }
    if let Overlay::Palette(menu) = &mut state.overlay {
        menu.page = palette::page(frame.area());
    }
    if let Overlay::Diagnostics(menu) = &mut state.overlay {
        let (rect, page) = diagnostics::layout(area, menu.expanded);
        menu.width = usize::from(rect.width.saturating_sub(2));
        menu.page = page;
    }
    if let Some(menu) = state.displayed_diff() {
        let idle = state.tab_idle();
        let theme = Theme::default();
        if menu.preview.is_some() {
            if let Overlay::Diff(menu) = &mut state.overlay {
                menu.invalidate_files();
                menu.painted = diff::image::draw(frame, menu, &theme);
            }
            return;
        }
        let (review, chat) = review_chat::draw(frame, state, menu, &theme);
        if let Overlay::Diff(menu) = &mut state.overlay {
            menu.chat = chat;
            diff::prepare(review, menu, idle);
            menu.painted = diff::draw(frame, review, menu, &theme, idle, &state.keymap);
            return;
        }
    } else if let Overlay::Diff(menu) = &mut state.overlay {
        menu.invalidate_files();
    }
    if let Overlay::Workers(menu) = &mut state.overlay {
        workers::prepare(
            area,
            menu,
            state.pending_permission.is_none()
                && state.pending_question.is_none()
                && state.pending_secret.is_none(),
        );
        let screen = state
            .activity_terminal_available()
            .then(|| frame.area().as_size());
        if let Overlay::Workers(menu) = &mut state.overlay {
            menu.terminal_screen = screen;
        }
    }
    if let Overlay::Jobs(menu) = &mut state.overlay {
        jobs::prepare(
            area,
            frame.area().as_size(),
            menu,
            state.pending_permission.is_none()
                && state.pending_question.is_none()
                && state.pending_secret.is_none(),
        );
        if state.active_agent.is_some() {
            menu.reviewed = None;
        }
    }
    if let Overlay::Media(menu) = &mut state.overlay {
        let visible = media::fits(area)
            && state.pending_permission.is_none()
            && state.pending_question.is_none()
            && state.pending_secret.is_none();
        menu.confirmation_visible = menu.removing() && visible;
        if !visible {
            menu.motion.pause();
        }
        menu.view.painted = (visible
            && menu.panel.is_none()
            && (matches!(menu.preview, super::media::Preview::Ready(_))
                || menu.video() && matches!(menu.preview, super::media::Preview::Metadata)))
        .then(|| media::preview_area(area).as_size());
    }
    let steer = state.queue_source();
    let append = state.queue_merge_frame(frame.area().as_size());
    if let Overlay::Queue(menu) = &mut state.overlay {
        let (rect, _, preview) = queue_geometry(area, menu.matches.len());
        let visible = rect.width >= 38 && rect.height >= 7 && preview != 0;
        menu.painted = steer.filter(|_| visible);
        let append = append.filter(|_| visible);
        if menu.merge.as_deref() != append.as_ref() {
            menu.merge = append.map(Box::new);
        }
        if rect.width >= 38
            && rect.height >= 7
            && preview != 0
            && state.pending_permission.is_none()
            && state.pending_question.is_none()
            && state.pending_secret.is_none()
        {
            menu.click_wait = false;
        }
        menu.preview_size = (usize::from(rect.width.saturating_sub(2)), preview);
        menu.confirmation_visible = menu.deleting
            && rect.width >= 38
            && rect.height >= 7
            && state.pending_permission.is_none()
            && state.pending_question.is_none()
            && state.pending_secret.is_none();
    }
    state.question_page = prior_question;
    if matches!(&state.overlay, Overlay::Overview(menu) if !menu.current(state)) {
        state.close_overlay();
        state.suppress_repeat = true;
    }
    let (viewport, modals) = draw_frame(frame, state, true);
    if modals.exit_visible {
        state.paint_exit(frame.area().as_size());
    }
    if let Overlay::Fast(review) = &mut state.overlay {
        // The modal reports whether every price and route line actually
        // fit in the chat pane. Resize checks use the whole terminal.
        review.screen = modals.fast_visible.then_some(frame.area().as_size());
    }
    if let Overlay::Queue(menu) = &mut state.overlay {
        menu.pointer = modals.queue_list;
    }
    if let Overlay::Jobs(menu) = &mut state.overlay {
        menu.pointer.frame = modals.job_list;
    }
    if let Overlay::Workers(menu) = &mut state.overlay {
        menu.pointer.frame = modals.worker_list;
    }
    if let Overlay::Fork(menu) = &mut state.overlay {
        menu.pointer.bind(modals.fork_list);
    }
    if let Some(can_dock) = modals.can_dock {
        state.bind_sidebar_dock(can_dock);
    }
    state.sidebar.panel = modals.overview.links.or(modals.sidebar);
    if let Overlay::Overview(menu) = &mut state.overlay {
        menu.layout(modals.overview.paging);
    }
    state.debug.mark_local_bar(modals.status.local_debug);
    if let Some(banner) = &mut state.failure {
        banner.painted = modals.failure;
    }
    if let Some(player) = &mut state.pip {
        if let Some(frame) = modals.pip {
            player.bind(frame);
        } else {
            state.close_pip();
        }
    }
    if let Overlay::Media(menu) = &mut state.overlay {
        menu.frame = modals.media;
        if let Some(frame) = menu.frame {
            menu.panel_top = menu.panel_top.min(frame.last);
        }
        let stage = media::preview_area(area);
        state.paint_media_pointer(
            frame.area().as_size(),
            media::browser_area(area),
            stage,
            || session_images::painted_cells(frame, stage, &Theme::default()),
        );
    }
    state.question_page = modals.question;
    state.question_pointer = modals.question_pointer;
    if modals.delete_visible {
        state.mark_delete_frame();
    }
    state.paint_drafts(
        frame.area().as_size(),
        area,
        modals.memory_visible,
        modals.draft_list,
    );
    if let Overlay::Palette(menu) = &mut state.overlay {
        if let Some(review) = &mut menu.review {
            review.screen = modals.compact_visible.then_some(frame.area().as_size());
        }
        if let Some(review) = &mut menu.history {
            review.painted = modals
                .palette
                .history
                .filter(|_| !state.directory_blurred && area.width >= 24 && area.height >= 8)
                .map(|step| (frame.area().as_size(), menu.selected, step));
        }
    }
    if state.prompt_available() && area.width >= 24 && area.height >= 8 {
        state.palette_pointer.arrived();
        state.palette_pointer.frame = modals.palette.pointer;
    }
    if let Some(target) = &mut state.transcript_palette {
        target.review(
            modals.palette.command,
            viewport.as_ref().and_then(|view| view.single_group),
        );
    }
    if let Some(panel) = &mut state.saved_search {
        if viewport
            .as_ref()
            .is_some_and(|view| view.width != state.transcript_width)
        {
            panel.reset("");
        } else {
            panel.painted = modals.saved_ready;
        }
    }
    state.painted_session_choice = modals.local_session;
    if let Some(view) = &mut state.local_scope {
        view.painted = modals.local_session;
    }
    // A short frame may show only the query, an error or another prompt.
    // Keep the page unarmed until the highlighted row actually fits.
    if state.paging_chats && area.width >= 24 && area.height >= 8 {
        let ready = match &state.overlay {
            Overlay::Tabs {
                painted, matches, ..
            } => painted.is_some() || matches.is_empty(),
            Overlay::Sessions { matches, .. } => {
                modals.local_session.is_some() || matches.is_empty()
            }
            Overlay::Workspaces(menu) => {
                !menu.can_page()
                    || menu.matches.is_empty()
                    || menu.visible_chat.is_some()
                    || menu.visible_folder.is_some()
            }
            _ => true,
        };
        if ready {
            state.tabs.button_barrier = false;
            state.paging_chats = false;
        }
    }
    let armed = match &state.overlay {
        Overlay::Tabs { .. } => state.tab_lookup_ticket.is_some(),
        Overlay::Workspaces(menu) => menu.visible_folder.is_some() || menu.visible_chat.is_some(),
        Overlay::Sessions { query, .. } => {
            modals.local_session.is_some() && super::sessions::chat_literal_id(query).is_some()
        }
        _ => false,
    };
    state.lookup_screen = armed.then(|| area.as_size());
    if let Some(menu) = &mut state.skill_menu {
        menu.pointer.bind(modals.painted_skill);
    }
    if let (Some(menu), Some(page)) = (&mut state.agent_menu, modals.agent_page) {
        menu.page = page.page;
        menu.painted = true;
        menu.new_chat_visible = page.new_chat;
        menu.pointer.frame = Some(page);
    }
    state.bind_recent(modals.file_path.as_ref().and_then(|shown| shown.recent));
    state.bind_worker(modals.file_path.as_ref().and_then(|shown| shown.worker));
    if matches!(state.overlay, Overlay::Files { .. }) {
        // Use the actual painted popup. Images and status rows can shrink
        // its available height independently of the composer's text.
        state.file_menu.needs_frame = modals.file_path.is_none();
        state.file_menu.preview = modals.file_path.and_then(|shown| shown.preview);
    }
    state.bind_scrollbar(viewport.as_ref().and_then(|view| view.track));
    state.tab_pointer.bind(modals.tabs);
    if modals.animated_tabs {
        state.tabs.spinner.painted(prior_spinner, Instant::now());
    }
    state.tabs.picker = modals.tab_picker;
    state.tab_pointer.paint_close(frame);
    state.tab_pointer.tooltip = draw_compact_preview(frame, state);
    state.queue_labels = modals.queue_labels;
    state.emoji_cells.area = modals.composer_area;
    state.composer_targets = modals.composer_targets;
    state.completion_labels = modals.completion_labels;
    state.background_hint = modals.background_hint;
    state.goal_hint = modals
        .goal_hint
        .and_then(|hit| state.paint_goal_hint(hit, frame.area().as_size(), prior_goal));
    state.permission_view = modals.permission;
    state.mark_tool_frame(modals.secret_visible);
    state.retain_permission_selection();
    if let Some(review) = &mut state.composer.restored_steer {
        review.painted = modals.steer_visible;
    }
    if let Some(help) = modals.help {
        state.help_scroll = help;
    }
    if let Some(navigation) = modals.navigation {
        navigation.apply(state);
    } else if let Some(menu) = state.timeline_menu_mut() {
        menu.invalidate_rows();
    }
    if viewport.is_none() {
        state.selection.clear();
    }
    if let Some(viewport) = viewport {
        if let Some(images) = &mut state.prompt_images {
            images.drawn = viewport.image_hits.staged;
        }
        state.selection.bind(
            viewport.selection,
            viewport.image_hits.hits,
            frame.area().as_size(),
        );
        state.transcript_width = viewport.width;
        state.summary_reflow_pending = false;
        if let Some(cache) = &mut state.session_images {
            cache.visible = viewport.images;
        }
        // A live Find preview owns no scroll position. Closing it leaves
        // the original anchor, tool selection and follow mode intact.
        if super::find::active(state) {
            return;
        }
        if viewport.resume_follow {
            state.follow_latest();
        }
        state.viewport_rows = viewport.height;
        state.viewport_entry = viewport.entry;
        state.viewport_line = viewport.line;
        state.viewport_padding = viewport.padding;
        if viewport.stale_jump {
            state.navigation_cursor = None;
        }
        state.pending_jump = None;
        state.scroll_back = viewport.offset;
        if state.tab_pointer.tooltip.is_none() {
            state.sidebar.meter = modals.status.meter;
        }
        if let Some(hit) = modals.status.directory {
            state.bind_directory(frame.area().as_size(), hit, prior_directory);
        }
        let links = modals.status.activity;
        if modals.status.latest.is_some() || links != super::display::ActivityLinks::default() {
            state.bind_latest(
                frame.area().as_size(),
                modals.status.latest.unwrap_or_default(),
                links,
                prior_latest,
            );
        }
        if state.overlay.is_none() {
            if !viewport.activity_open {
                state.open_activity = None;
            }
            super::tool_output::Pointer::bind(
                state,
                frame.area().as_size(),
                viewport.regions,
                viewport.groups,
            );
            state.transcript_palette = super::tool_output::PaletteTranscript::painted(
                state,
                frame.area().as_size(),
                viewport.summary,
                viewport.single_group,
            );
            state.output_target = viewport.output.and_then(|(entry, ordinal)| {
                super::tool_output::Source::painted(state, entry, ordinal).map(Box::new)
            });
        }
    }
}

struct Viewport {
    resume_follow: bool,
    summary: Option<(usize, bool)>,
    groups: Vec<super::tool_output::GroupLine>,
    single_group: Option<super::tool_output::GroupLine>,
    activity_open: bool,
    regions: Vec<super::tool_output::Region>,
    output: Option<(usize, usize)>,
    selection: Option<TextProjection>,
    images: Vec<super::media::Source>,
    image_hits: graphics::Targets,
    track: Option<Track>,
    width: usize,
    height: usize,
    offset: usize,
    entry: Option<usize>,
    line: usize,
    padding: usize,
    stale_jump: bool,
}

#[derive(Default)]
struct ModalLayout {
    exit_visible: bool,
    fast_visible: bool,
    compact_visible: bool,
    palette: palette::Paint,
    can_dock: Option<bool>,
    sidebar: Option<Box<super::sidebar::Panel>>,
    overview: sidebar::DrawerLayout,
    failure: Option<failure::Target>,
    media: Option<super::media::PanelFrame>,
    pip: Option<super::media::pip::Paint>,
    question: Option<QuestionPage>,
    question_pointer: QuestionPointer,
    steer_visible: bool,
    secret_visible: bool,
    delete_visible: bool,
    memory_visible: bool,
    draft_list: Option<Box<super::app::draft_pointer::Frame>>,
    agent_page: Option<Box<super::app::agent_pointer::Frame>>,
    painted_skill: Option<Box<super::app::skill_pointer::Frame>>,
    local_session: Option<uuid::Uuid>,
    saved_ready: bool,
    file_path: Option<FilePaint>,
    completion_labels: Option<CompletionLabels>,
    navigation: Option<super::find::Selection>,
    tabs: Option<tab_strip::Projection>,
    animated_tabs: bool,
    tab_picker: Option<Box<tab_picker::Frame>>,
    queue_labels: super::queue::Labels,
    queue_list: Option<Box<super::queue::pointer::Frame>>,
    fork_list: Option<Box<super::fork_picker::pointer::Paint>>,
    job_list: Option<Box<super::app::job_pointer::Frame>>,
    worker_list: Option<Box<super::app::worker_pointer::Frame>>,
    composer_area: Rect,
    composer_targets: Option<Box<ComposerTargets>>,
    status: StatusTargets,
    background_hint: Option<Rect>,
    goal_hint: Option<Rect>,
    permission: Option<PermissionViewport>,
    help: Option<HelpScroll>,
}

fn draw_frame(
    frame: &mut Frame,
    state: &AppState,
    interactive: bool,
) -> (Option<Viewport>, ModalLayout) {
    let theme = Theme::default();
    let area = if interactive {
        state.terminals.chat_area(frame.area())
    } else {
        frame.area()
    };
    if area.width == 0 || area.height == 0 {
        return (None, ModalLayout::default());
    }
    frame.render_widget(Block::new().style(theme.base()), area);

    if let Some(modal) = state.pending_permission.as_ref().filter(|_| {
        state.permission_fullscreen()
            && state.pending_question.is_none()
            && state.pending_secret.is_none()
    }) {
        // Do not paint the transcript, drafts or thumbnails behind this view.
        return (
            None,
            ModalLayout {
                palette: palette::Paint::default(),
                exit_visible: false,
                fast_visible: false,
                compact_visible: false,
                can_dock: None,
                overview: sidebar::DrawerLayout::default(),
                sidebar: None,
                failure: None,
                media: None,
                pip: None,
                question: None,
                question_pointer: Default::default(),
                steer_visible: false,
                secret_visible: false,
                delete_visible: false,
                memory_visible: false,
                draft_list: None,
                agent_page: None,
                painted_skill: None,
                local_session: None,
                saved_ready: false,
                file_path: None,
                completion_labels: None,
                tabs: None,
                animated_tabs: false,
                tab_picker: None,
                queue_labels: Default::default(),
                queue_list: None,
                fork_list: None,
                job_list: None,
                worker_list: None,
                composer_area: Rect::default(),
                composer_targets: None,
                status: StatusTargets::default(),
                background_hint: None,
                goal_hint: None,
                navigation: None,
                permission: render_permission_modal(frame, area, modal, state, &theme),
                help: None,
            },
        );
    }
    let status_height = 1u16.min(area.height);
    let footer_height = u16::from(area.height > status_height && show_footer(state));
    let remaining = area
        .height
        .saturating_sub(status_height)
        .saturating_sub(footer_height);
    let images = state
        .prompt_images
        .as_ref()
        .filter(|images| interactive && images.matches(state) && fits_prompt_images(state, area));
    let extra = images.map_or(0, |images| {
        let columns = file_columns(usize::from(area.width.saturating_sub(2)));
        images.row_count(columns) * PREVIEW_HEIGHT
    });
    let composer_height = if super::find::active(state) {
        remaining.saturating_sub(1).clamp(1, 2)
    } else {
        composer_height(state, area.width).saturating_add(extra)
    }
    .min(remaining);
    // The vertical layout shares only the transcript. Determine its
    // available width after reserving the complete composer and sidebar.
    let visible = tab_strip_visible(area, state);
    let (tab_width, width_limit) = if visible && state.view.vertical_tabs {
        vertical_tab_width(
            Rect {
                height: remaining.saturating_sub(composer_height),
                ..area
            },
            state,
        )
    } else {
        (0, 0)
    };
    let tabs_height = u16::from(visible && tab_width == 0);
    let remaining = remaining.saturating_sub(tabs_height);
    let composer_height = composer_height.min(remaining);
    let transcript_height = remaining.saturating_sub(composer_height);

    let status_area = Rect::new(area.x, area.y, area.width, status_height);
    let tabs_area = Rect::new(area.x, area.y + status_height, area.width, tabs_height);
    let transcript_area = Rect::new(
        area.x,
        area.y + status_height + tabs_height,
        area.width,
        transcript_height,
    );
    let composer_y = area.y + status_height + tabs_height + transcript_height;
    let composer_area = Rect::new(area.x, composer_y, area.width, composer_height);
    let footer_area = Rect::new(
        area.x,
        composer_y + composer_height,
        area.width,
        footer_height,
    );

    let can_dock = sidebar::can_dock(transcript_area, state);
    let (mut transcript_area, sidebar) = sidebar::draw(frame, transcript_area, state, &theme);
    let mut animated_tabs = false;
    let tabs = if tab_width > 0 {
        let column = Rect {
            width: tab_width,
            ..transcript_area
        };
        transcript_area.x = column.right();
        transcript_area.width -= tab_width;
        render_tab_column(
            frame,
            column,
            width_limit,
            state,
            &theme,
            interactive,
            &mut animated_tabs,
        )
    } else if tabs_height > 0 {
        render_tab_strip(
            frame,
            tabs_area,
            state,
            &theme,
            interactive,
            &mut animated_tabs,
        )
    } else {
        None
    };
    let dock = interactive
        && matches!(&state.overlay, Overlay::Media(menu) if menu.video() && !menu.removing())
        && media::pip::fits(transcript_area)
        && state.pip_allowed();
    let pip = if interactive {
        media::pip::draw(frame, state, &mut transcript_area, &theme)
    } else {
        None
    };
    let failure = if interactive {
        failure::draw(frame, state, &mut transcript_area, &theme)
    } else {
        None
    };
    let content = transcript_content(transcript_area, state);
    let width = usize::from(content.width).max(1);
    let mut preview = super::find::Preview::new(state, width);
    let mut offset = render_transcript(
        frame,
        transcript_area,
        state,
        &theme,
        preview.as_ref(),
        interactive,
    );
    // Only this frame knows whether the visible lines still overflow
    // after a fold, filter, resize or tool selection.
    let status = if state.debug.panel && state.prompt_available() {
        super::debug::panel(frame, status_area, state, &theme);
        StatusTargets::default()
    } else {
        let hovered = tabs
            .as_ref()
            .and_then(|map| state.tab_pointer.hovered_title(map, state));
        render_status(
            frame,
            status_area,
            state,
            &theme,
            offset.as_ref(),
            hovered,
            interactive,
        )
    };
    let mut queue_labels = Default::default();
    let composer_targets = if let Some(find) = preview.as_mut() {
        render_find(frame, composer_area, content, find, state, &theme);
        None
    } else {
        render_composer(
            frame,
            composer_area,
            state,
            &theme,
            images,
            offset.as_mut().map(|view| &mut view.image_hits),
            (interactive
                && (state.dock_ready()
                    || state.queue_enter_available()
                    || state.may_steer_by_enter()))
            .then_some(&mut queue_labels),
        )
    };
    let (background_hint, goal_hint) =
        render_footer(frame, footer_area, state, &theme, &mut queue_labels);
    let (file_path, completion_labels) =
        render_completion_popups(frame, area, composer_area, state, &theme);
    let mut modals = render_modal_overlays(frame, area, state, &theme, width, dock);
    modals.pip = pip;
    modals.can_dock = Some(can_dock);
    modals.sidebar = sidebar;
    modals.steer_visible = state.restored_review().is_some()
        && !super::find::active(state)
        && composer_area.height >= if compact_prompt(state) { 1 } else { 3 }
        && footer_area.height > 0
        && footer_area.width >= 16;
    modals.file_path = file_path;
    modals.completion_labels = completion_labels;
    if let Some(mut find) = preview {
        if composer_area.height >= 2 && composer_area.width >= 24 {
            find.selection
                .mark_page(state, find.current.as_ref(), frame.area().as_size());
        }
        modals.navigation = Some(find.selection);
    }
    modals.tabs = tabs;
    modals.animated_tabs = animated_tabs;
    modals.status = status;
    if interactive {
        modals.status.activity.switch = activity_tabs(frame, area, state, &theme);
        modals.status.activity.terminal = activity_terminal(frame, area, state, &theme);
    }
    modals.queue_labels = queue_labels;
    modals.composer_area = composer_area;
    modals.composer_targets = composer_targets;
    modals.background_hint = background_hint;
    modals.goal_hint = goal_hint;
    modals.failure = failure;
    (offset, modals)
}

// ---------------------------------------------------------------------------
// Status rail
// ---------------------------------------------------------------------------

/// Keyboard hint in either dialog, with a target only on underlined cells.
fn activity_terminal(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &Theme,
) -> Option<(Rect, BuiltinCommand)> {
    if !state.activity_terminal_ready() {
        return None;
    }
    let panel = match &state.overlay {
        Overlay::Workers(_) => workers::rect(area)?,
        Overlay::Jobs(_) => jobs::geometry(area)?,
        _ => return None,
    };
    let owner = state.terminal_link_owner();
    let style = Style::new().fg(theme.accent_soft).bg(theme.surface);
    let strip = Rect::new(panel.right() - 16, panel.bottom() - 1, 14, 1);
    let label = Rect::new(strip.x + 1, strip.y, strip.width - 2, 1);
    let hint_style = if owner.is_some() {
        style.add_modifier(Modifier::UNDERLINED)
    } else {
        style
    };
    frame.render_widget(
        Line::from(vec![
            Span::styled(" ", style),
            Span::styled("F2 Terminals", hint_style),
            Span::styled(" ", style),
        ]),
        strip,
    );
    owner.map(|tab| (label, tab))
}

// The two activity links are painted on the right edge of the modal
// title after its contents. Keep the worker action to their left.
const ACTIVITY_TAB_COLUMNS: u16 = 16;

/// The right side of the list border is free at the minimum size shared
/// by both dialogs. Only the inactive tab is a target, never a row or a
/// confirmation. A permission dialog suppresses both labels.
fn activity_tabs(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &Theme,
) -> Option<(Rect, BuiltinCommand)> {
    let destination = state.activity_tab()?;
    let workers = workers::rect(area)?;
    let jobs = jobs::geometry(area)?;
    let rect = match destination {
        BuiltinCommand::Jobs => workers,
        BuiltinCommand::Workers => jobs,
        _ => return None,
    };
    let active = Style::new()
        .fg(theme.accent)
        .bg(theme.surface)
        .add_modifier(Modifier::BOLD);
    let link = Style::new()
        .fg(theme.accent_soft)
        .bg(theme.surface)
        .add_modifier(Modifier::UNDERLINED);
    let workers = Rect::new(rect.right() - ACTIVITY_TAB_COLUMNS, rect.y, 7, 1);
    let jobs = Rect::new(rect.right() - 6, rect.y, 4, 1);
    let to_jobs = destination == BuiltinCommand::Jobs;
    frame.render_widget(
        Span::styled("Workers", if to_jobs { active } else { link }),
        workers,
    );
    frame.render_widget(
        Span::styled("Jobs", if to_jobs { link } else { active }),
        jobs,
    );
    Some((if to_jobs { jobs } else { workers }, destination))
}

fn workspace_label(name: &str) -> String {
    name.replace(|c:char|c.is_control() || matches!(c, '\u{061c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{206f}' | '\u{feff}'), " ")
}

#[derive(Default)]
struct StatusTargets {
    local_debug: bool,
    meter: Option<Box<super::sidebar::UsageMeter>>,
    latest: Option<Rect>,
    activity: super::display::ActivityLinks,
    directory: Option<Rect>,
}

fn render_status(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &Theme,
    viewport: Option<&Viewport>,
    hovered: Option<(usize, &str)>,
    interactive: bool,
) -> StatusTargets {
    if area.height == 0 || area.width == 0 {
        return StatusTargets::default();
    }
    let surface = Style::new().bg(theme.surface).fg(theme.text);
    frame.render_widget(Block::new().style(surface), area);
    if state.selectable_chat() && state.selection.active() {
        let cue = if state.view.copy_on_select {
            " Release to copy · Esc cancel"
        } else if area.width >= 40 && state.may_ask_selection() {
            " Ctrl+Y copy · Ctrl+B ask · Esc cancel"
        } else {
            " Ctrl+Y copy · Esc cancel"
        };
        frame.render_widget(Paragraph::new(cue).style(theme.keycap()), area);
        return StatusTargets::default();
    }
    let chrome = compact_prompts::Chrome::mini(state);
    if interactive {
        if let Some(title) = state.selection.hover_title(state, frame.area().as_size()) {
            let line = Line::from(vec![
                Span::styled(
                    format!(" @{title}"),
                    surface.fg(theme.accent).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    chrome.choose(" · Click to review", " - Click to review"),
                    surface.fg(theme.secondary),
                ),
            ]);
            // Never truncate a name into another tab's identity.
            if line.width() <= usize::from(area.width) {
                frame.render_widget(Paragraph::new(line), area);
                return StatusTargets::default();
            }
        }
    }
    let badge = theme.mode_badge(state.mode);
    let dot = chrome.choose(" · ", " - ");
    let separator = Style::new().fg(theme.border).bg(theme.surface);
    let workspace_style = Style::new().fg(theme.muted).bg(theme.surface);
    let title = if state.session_title.trim().is_empty() {
        "new session".to_owned()
    } else {
        state.session_title.clone()
    };
    let mut left: Vec<Span<'static>> = vec![
        Span::styled(
            chrome.choose(" ◆ ", "[T] "),
            Style::new()
                .fg(theme.accent)
                .bg(theme.surface)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            if state.quiet_mini() {
                chrome.choose("mini quiet · F12 all", "mini quiet - F12 all")
            } else if state.mini_inspect && state.mini_quiet {
                chrome.choose("mini all · F12 quiet", "mini all - F12 quiet")
            } else if state.mini_replay.is_some() {
                "mini"
            } else {
                "opencode-rs"
            },
            Style::new()
                .fg(theme.text)
                .bg(theme.surface)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("  ", surface),
        Span::styled(format!(" {} ", state.mode.as_str().to_uppercase()), badge),
        Span::styled("  ", surface),
    ];
    // T98: show the active custom primary agent on the status rail; Build is
    // the default and stays implicit.
    if let Some(agent) = &state.active_agent {
        left.push(Span::styled(
            format!("agent: {}", state.agent_labels.name(agent)),
            Style::new()
                .fg(theme.warning)
                .bg(theme.surface)
                .add_modifier(Modifier::BOLD),
        ));
        left.push(Span::styled("  ", surface));
    }
    let same_route = state.displayed_model() == state.model_id;
    let effective = state.agent_labels.detail(state.displayed_model());
    let base = state.agent_labels.detail(&state.model_id);
    left.push(Span::styled(
        if same_route {
            base.to_owned()
        } else {
            format!("{effective}{dot}base {base}")
        },
        Style::new()
            .fg(theme.accent_soft)
            .bg(theme.surface)
            .add_modifier(Modifier::BOLD),
    ));
    let meter_at = left.len();
    // A bounded replay cannot provide reliable session-wide cost totals.
    if state.mini_replay.is_none() {
        left.extend([
            Span::styled("   ", surface),
            Span::styled(
                state.token_label(),
                Style::new().fg(theme.secondary).bg(theme.surface),
            ),
            Span::styled("  ", surface),
            Span::styled(
                state.status_cost(),
                Style::new().fg(theme.success).bg(theme.surface),
            ),
        ]);
    }
    let usage_end = left.len();
    let mut workspace_at = usage_end + 1;
    left.extend([
        Span::styled(chrome.choose("  │  ", "  |  "), separator),
        Span::styled(workspace_label(&state.workspace_name), workspace_style),
        Span::styled(dot, separator),
        Span::styled(
            title,
            Style::new()
                .fg(theme.text)
                .bg(theme.surface)
                .add_modifier(Modifier::ITALIC),
        ),
    ]);
    let tasks = state.current_todos();
    if !tasks.is_empty() {
        let done = tasks
            .iter()
            .filter(|todo| matches!(todo.status, TodoStatus::Completed))
            .count();
        left.push(Span::styled(
            format!(
                "   {} {done}/{}{}",
                chrome.choose("☑", "#"),
                tasks.len(),
                if state.todos_limited() { "+" } else { "" }
            ),
            Style::new().fg(theme.secondary).bg(theme.surface),
        ));
    }
    if !state.diagnostics.is_empty() {
        let total: usize = state.diagnostics.values().sum();
        if total > 0 {
            left.push(Span::styled(
                if area.width >= 100 {
                    format!(
                        "   {} {total}{dot}{}",
                        chrome.choose("⚠", "!"),
                        state.short_hint("diagnostics.list", "Ctrl+X L", "/problems")
                    )
                } else {
                    format!("   ⚠ {total}")
                },
                Style::new().fg(theme.warning).bg(theme.surface),
            ));
        }
    }

    let (glyph, label, glyph_style) = status_glyph(state, theme);
    let mut right: Vec<Span<'static>> = Vec::new();
    if state.auto_approve {
        right.push(Span::styled(
            " AUTO ",
            Style::new()
                .fg(theme.surface)
                .bg(theme.warning)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if state.stash_len() != 0 && state.stash_available() {
        right.push(Span::styled(
            {
                let key = state.short_hint("prompt.stash.list", "F10", "");
                let count = state.stash_len();
                if key.is_empty() {
                    format!("{count} stashed  ")
                } else {
                    format!("{key}{dot}{count} stashed  ")
                }
            },
            Style::new().fg(theme.secondary).bg(theme.surface),
        ));
    }
    let scroll_at = right.len();
    if state.quit_armed {
        right.push(Span::styled(
            "Esc again to quit  ",
            Style::new()
                .fg(theme.warning)
                .bg(theme.surface)
                .add_modifier(Modifier::BOLD),
        ));
    }
    right.push(Span::styled(
        format!("{glyph} {label} "),
        glyph_style.bg(theme.surface),
    ));

    // Reserve the complete activity, approval and quit indicators.
    // Only the visible label is clickable, never its separating spaces.
    let used = right.iter().map(Span::width).sum::<usize>();
    let room = usize::from(area.width).saturating_sub(used + 2);
    // A jump to a message near the tail can align it with the top by
    // adding rows below it, even when no transcript lines remain offscreen.
    let away = interactive
        && viewport.is_some_and(|v| v.offset > 0 || v.padding > 0)
        && state.offers_latest();
    let mouse = away && state.view.mouse_capture;
    let latest = (away && !mouse).then(|| {
        // Ctrl+Alt+G also follows the tail if the configurable key is off.
        let key = transcript_shortcut(state, "session.last", "Ctrl+End", "Ctrl+Alt+G");
        format!("{key} latest")
    });
    let choices = [
        (
            chrome.choose("Jump to latest ↓", "Jump to latest v"),
            mouse,
            true,
        ),
        (chrome.choose("Latest ↓", "Latest v"), mouse, true),
        (
            latest.as_deref().unwrap_or_default(),
            latest.is_some(),
            false,
        ),
        (
            chrome.choose("▲ scrolled", "^ scrolled"),
            !state.follow_latest && viewport.is_none_or(|v| !v.resume_follow),
            false,
        ),
    ];
    let mut hit = None;
    if let Some((label, _, clickable)) = choices
        .into_iter()
        .find(|(label, enabled, _)| *enabled && Span::raw(*label).width() <= room)
    {
        let mut style = Style::new().fg(theme.warning).bg(theme.surface);
        if clickable {
            style = style.add_modifier(Modifier::UNDERLINED);
            let suffix = right[scroll_at..].iter().map(Span::width).sum::<usize>();
            let width = Span::raw(label).width();
            hit = Some(Rect::new(
                area.right() - (suffix + width + 2) as u16,
                area.y,
                width as u16,
                1,
            ));
        }
        right.insert(scroll_at, Span::styled(label.to_owned(), style));
        right.insert(scroll_at + 1, Span::raw("  "));
    }
    // The jump target is right-aligned. Insert before it only if the
    // entire count fits without displacing controls or the mode label.
    let mut activity = super::display::ActivityLinks::default();
    let (label, jobs) = match state.shell_results() {
        Some(count) => ("shell result", count),
        None => (
            "shell",
            state.running_shells().map_or(0, |(_, count)| count),
        ),
    };
    for (label, count, slot, can_open) in [
        (
            "worker",
            state.active_worker_count(),
            &mut activity.workers,
            state.worker_link(),
        ),
        (label, jobs, &mut activity.shells, jobs > 0),
    ] {
        if count == 0 {
            continue;
        }
        let plural = if count == 1 { "" } else { "s" };
        let text = format!("{count} {label}{plural}  ");
        let occupied = right.iter().map(Span::width).sum::<usize>();
        if occupied + text.len() + 24 > usize::from(area.width) {
            continue;
        }
        let mut style = Style::new().fg(theme.secondary).bg(theme.surface);
        if can_open && state.view.mouse_capture {
            let suffix = right[scroll_at..].iter().map(Span::width).sum::<usize>();
            *slot = Some(Rect::new(
                area.right() - (suffix + text.len()) as u16,
                area.y,
                (text.len() - 2) as u16,
                1,
            ));
            style = style.add_modifier(Modifier::UNDERLINED);
        }
        right.insert(scroll_at, Span::styled(text, style));
    }
    let right_width = u16::try_from(right.iter().map(Span::width).sum::<usize>())
        .unwrap_or(u16::MAX)
        .min(area.width);
    let left_width = area.width.saturating_sub(right_width);
    // Keep the activity, approval and quit indicators intact. Grow the
    // cache detail only if there is space for both readings and a title.
    if let Some(meter) = state.meter() {
        let available = usize::from(left_width)
            .saturating_sub(left[..meter_at].iter().map(Span::width).sum())
            .saturating_sub(3);
        let mut label = format!("ctx {}", meter.context);
        if label.len() <= available {
            if let Some(cache) = meter.cache {
                let extra = format!("{dot}{cache} cached");
                let totals = left[meter_at..usage_end]
                    .iter()
                    .map(Span::width)
                    .sum::<usize>();
                if label.len() + extra.chars().count() + totals + 24 <= available {
                    label.push_str(&extra);
                }
            }
            let color = if meter.warning {
                theme.warning
            } else {
                theme.accent
            };
            workspace_at += 2;
            left.insert(meter_at, Span::styled("   ", surface));
            left.insert(
                meter_at + 1,
                Span::styled(label, Style::new().fg(color).bg(theme.surface)),
            );
        }
    }
    // Only the private Mini rail can display catalog labels. Keep the
    // effective route, base, meter and the full folder target first.
    if state.mini_replay.is_some() && hovered.is_none() && effective == state.displayed_model() {
        let occupied = left[..=workspace_at].iter().map(Span::width).sum::<usize>();
        let spare = usize::from(left_width).saturating_sub(occupied);
        if let Some(identity) = models::status_identity(state, dot, spare) {
            left[meter_at - 1].content = if same_route {
                format!("{effective}{identity}")
            } else {
                format!("{effective}{identity}{dot}base {base}")
            }
            .into();
        }
    }
    // Missing receipts need an explicit unknown price. When the long
    // label alone would crowd out the local debug badge, use the same
    // dash as the token count. Fit before measuring any click targets.
    let debug_rail =
        interactive && hovered.is_none() && state.prompt_available() && state.debug.local_bar();
    if debug_rail && state.mini_replay.is_none() && state.price_unavailable() {
        let used = left.iter().map(Span::width).sum::<usize>();
        let compact = "cost —";
        let saved = left[workspace_at - 2]
            .width()
            .saturating_sub(Span::raw(compact).width());
        let fits = |width| {
            usize::from(left_width).saturating_sub(width) >= super::debug::LOCAL_LABEL_SPACE
        };
        if !fits(used) && fits(used.saturating_sub(saved)) {
            left[workspace_at - 2].content = compact.into();
        }
    }
    // Only complete, visibly underlined readings open the private drawer.
    // Skip the gaps around them and any partially clipped final value.
    let mut meter = None;
    if interactive && hovered.is_none() && state.offers_usage() {
        let mut start = left[..meter_at].iter().map(Span::width).sum::<usize>();
        let mut hits = Vec::new();
        for label in &mut left[meter_at..workspace_at - 1] {
            let width = label.width();
            if start + width > usize::from(left_width) {
                break;
            }
            if !label.content.trim().is_empty() {
                label.style = label.style.add_modifier(Modifier::UNDERLINED);
                hits.push(Rect::new(area.x + start as u16, area.y, width as u16, 1));
            }
            start += width;
        }
        meter = super::sidebar::UsageMeter::new(state, frame.area().as_size(), hits);
    }
    // Borrow only the left status cells. The prompt, transcript, approval
    // state, activity and jump target never reflow or move under the mouse.
    if let Some((number, title)) = hovered {
        let tag = Span::styled(format!(" Tab {number} "), theme.keycap());
        let room = usize::from(left_width).saturating_sub(tag.width() + 2);
        if room >= 8 {
            left = vec![
                tag,
                Span::raw(" "),
                Span::styled(preview_label(title, room), surface),
            ];
        }
    }
    // Only a fully painted, unmodified folder name is actionable. A tab
    // preview can temporarily occupy the same cells. Leave it to the tab.
    let mut directory = None;
    if hovered.is_none() && state.offers_directory() {
        let start = left[..workspace_at].iter().map(Span::width).sum::<usize>();
        let folder = &mut left[workspace_at];
        let width = folder.width();
        if width > 0
            && start + width <= usize::from(left_width)
            && folder.content == state.workspace_name
            && folder.content.trim() == folder.content
        {
            folder.style = folder.style.add_modifier(Modifier::UNDERLINED);
            directory = Some(Rect::new(area.x + start as u16, area.y, width as u16, 1));
        }
    }
    // Preserve status controls, their hit rectangles and the entire existing
    // header. Diagnostics only borrow cells that would otherwise be empty.
    let mut local_debug = false;
    if debug_rail {
        let occupied = left.iter().map(Span::width).sum::<usize>();
        if let Some(label) = state
            .debug
            .local_label(usize::from(left_width).saturating_sub(occupied))
        {
            left.push(Span::styled(label, surface.fg(theme.accent)));
            local_debug = true;
        }
    }
    if state.mini_replay.is_none() && hovered.is_none() {
        // The price immediately precedes the workspace separator. Fit it
        // only after allocating complete hit targets at normal precision.
        fit_status_totals(&mut left, workspace_at - 2, usize::from(left_width));
    }
    if left_width > 0 {
        frame.render_widget(
            Paragraph::new(Line::from(left)),
            Rect::new(area.x, area.y, left_width, 1),
        );
    }
    if right_width > 0 {
        frame.render_widget(
            Paragraph::new(Line::from(right).right_aligned()),
            Rect::new(area.x + left_width, area.y, right_width, 1),
        );
    }
    StatusTargets {
        local_debug,
        meter,
        latest: hit,
        activity,
        directory,
    }
}

fn fit_status_totals(left: &mut Vec<Span<'static>>, price: usize, width: usize) {
    let tokens = price - 2;
    let token_end = left[..=tokens].iter().map(Span::width).sum::<usize>();
    if token_end > width {
        // A clipped suffix on e.g. 120.0k would shrink it to 120.
        left.truncate(tokens);
        return;
    }
    let room = width.saturating_sub(token_end + left[price - 1].width());
    if left[price].width() <= room {
        return;
    }
    // Never allow clipping to change an amount. Only insignificant
    // fractional zeroes may be dropped. The shortened label is inert,
    // and nothing beyond the clipped price moves into the free cells.
    left.truncate(price + 1);
    let label = &mut left[price].content;
    let short = if label.contains('.') {
        label.trim_end_matches('0').trim_end_matches('.')
    } else {
        ""
    };
    *label = if Span::raw(short).width() <= room {
        short.to_owned().into()
    } else {
        "".into()
    };
}

fn activity_glyph(state: &AppState) -> &'static str {
    if state.ascii_mini() {
        const ASCII: [&str; 4] = ["|", "/", "-", r"\"];
        return if state.view.animations {
            ASCII[(state.tick % 4) as usize]
        } else {
            "*"
        };
    }
    if state.view.animations {
        SPINNER[(state.tick % SPINNER.len() as u64) as usize]
    } else {
        "⋯"
    }
}

fn status_glyph(state: &AppState, theme: &Theme) -> (String, String, Style) {
    let chrome = compact_prompts::Chrome::mini(state);
    if state.busy {
        let glyph = activity_glyph(state);
        if state.cancelling {
            (
                glyph.to_owned(),
                "cancelling".to_owned(),
                Style::new().fg(theme.warning).add_modifier(Modifier::BOLD),
            )
        } else if let Some(label) = &state.retrying {
            (
                glyph.to_owned(),
                chrome.label(label),
                Style::new().fg(theme.warning),
            )
        } else if let Some((_, label)) = &state.tool_input {
            (
                glyph.to_owned(),
                chrome.label(label),
                Style::new().fg(theme.accent),
            )
        } else {
            (
                glyph.to_owned(),
                if state.goal_active() {
                    "goal running"
                } else {
                    "running"
                }
                .to_owned(),
                Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
            )
        }
    } else if state.last_stop == Some(TurnStopReason::Error) {
        (
            chrome.choose("✗", "x").to_owned(),
            "error".to_owned(),
            Style::new().fg(theme.error).add_modifier(Modifier::BOLD),
        )
    } else if state.last_stop == Some(TurnStopReason::Cancelled) {
        (
            chrome.choose("–", "-").to_owned(),
            "cancelled".to_owned(),
            Style::new().fg(theme.warning),
        )
    } else {
        (
            chrome.choose("●", "*").to_owned(),
            "ready".to_owned(),
            Style::new().fg(theme.success),
        )
    }
}

// ---------------------------------------------------------------------------
// Transcript
// ---------------------------------------------------------------------------

const WIDE_TRANSCRIPT: u16 = 64;

fn transcript_scrollbar(area: Rect, state: &AppState) -> bool {
    state.view.scrollbar && area.width >= 6 && area.height > 1
}

fn transcript_content(area: Rect, state: &AppState) -> Rect {
    let width = area.width - u16::from(transcript_scrollbar(area, state));
    // On compact screens, keep wrapped edits and path labels clear of
    // the right edge and the optional track. Leave the first 32 cells
    // for content. Find, selection and pointer targets share this rect.
    let margin = if width < WIDE_TRANSCRIPT && !state.transcript.is_empty() {
        width.saturating_sub(32).min(2)
    } else {
        0
    };
    Rect {
        width: width - margin,
        ..area
    }
}

#[derive(Default)]
struct OutputRows {
    cards: Vec<OutputRow>,
    summaries: Vec<SummaryControl>,
    groups: Vec<GroupHeader>,
    /// Index of the verified open header and the line just past its cards.
    open_group: Option<(usize, usize)>,
    content: Rect,
    screen: ratatui::layout::Size,
}

struct GroupHeader {
    has_cards: bool,
    complete: bool,
    entry: usize,
    ordinal: usize,
    end: usize,
    line: usize,
}

impl GroupHeader {
    fn pin(
        &mut self,
        lines: &mut [Line<'static>],
        top: usize,
        end: usize,
        content: Rect,
        theme: &Theme,
        ascii: bool,
    ) -> bool {
        // Overlay one row, without shifting the document, scrollbar or
        // tool ordinals. Never hide the last remaining heading in a group.
        if self.line >= top
            || top.saturating_add(1) >= end
            || content.height < 2
            || content.width < 13
        {
            return false;
        }
        let mut header = lines[self.line].clone();
        header.style = theme.muted_style().bg(theme.surface);
        let space = usize::from(content.width).saturating_sub(header.width());
        if space > 1 {
            let rule = if ascii { "-" } else { "─" };
            header.push_span(format!(" {}", rule.repeat(space - 1)));
        }
        lines[top] = header;
        self.line = top;
        true
    }

    fn visible(&self, top: usize, content: Rect) -> Option<super::tool_output::GroupLine> {
        let y = self.line.checked_sub(top)?;
        // Keep a complete title and its arrow in view before either input
        // can act. Never match the words "Activity" in the message body.
        if y >= usize::from(content.height) || content.width < 13 {
            return None;
        }
        Some(super::tool_output::GroupLine {
            entry: self.entry,
            ordinal: self.ordinal,
            end: self.end,
            content,
            cells: Rect::new(content.x + 2, content.y + y as u16, 1, 1),
        })
    }
}

struct OutputRow {
    entry: usize,
    ordinal: usize,
    inspect: Option<OutputClip>,
}

struct SummaryControl {
    entry: usize,
    hint: OutputHint,
    fold: bool,
}

struct OutputHint {
    line: usize,
    offset: usize,
    width: usize,
}

impl OutputHint {
    fn cells(&self, content: Rect, top: usize) -> Option<Rect> {
        let y = self.line.checked_sub(top)?;
        (y < usize::from(content.height) && self.offset + self.width <= usize::from(content.width))
            .then(|| {
                Rect::new(
                    content.x + self.offset as u16,
                    content.y + y as u16,
                    self.width as u16,
                    1,
                )
            })
    }
}

impl OutputRow {
    fn region(&self, cells: Rect, inspect: bool) -> super::tool_output::Region {
        super::tool_output::Region {
            entry: self.entry,
            cells,
            control: super::tool_output::Control::Tool {
                ordinal: self.ordinal,
                inspect,
            },
        }
    }
}

/// No label is assigned until the viewport has a keyboard owner. A clipped
/// or inactive action leaves its plain line count intact.
struct OutputClip {
    line: usize,
    hidden: usize,
    direction: &'static str,
}

impl OutputClip {
    fn paint(
        &self,
        state: &AppState,
        lines: &mut [Line<'_>],
        content: Rect,
        top: usize,
        shortcut: &str,
    ) -> Option<Rect> {
        let span = lines.get_mut(self.line)?.spans.first_mut()?;
        let (more, separator) = if state.ascii_mini() {
            ("~", " - ")
        } else {
            ("…", " · ")
        };
        let compact = content.width < 65;
        let prefix = if compact {
            format!("  {more} ")
        } else {
            format!("{}{separator}", span.content)
        };
        let cells = OutputHint {
            line: self.line,
            offset: Span::raw(prefix.as_str()).width(),
            width: Span::raw(shortcut).width(),
        }
        .cells(content, top)?;
        span.content = if compact {
            format!(
                "{prefix}{shortcut}{separator}{} {} output lines",
                self.hidden, self.direction
            )
        } else {
            format!("{prefix}{shortcut}")
        }
        .into();
        Some(cells)
    }
}

pub(super) fn transcript_shortcut(
    state: &AppState,
    action: &str,
    default: &'static str,
    fallback: &'static str,
) -> String {
    let hint = state.key_hint(action, default);
    // A custom leader can have several bindings, with the suffix only on
    // the last one. Keep one complete, usable chord even in that case.
    let chord = hint
        .rsplit(" / ")
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback);
    chord.strip_prefix("Ctrl+X/").unwrap_or(chord).to_owned()
}

struct OutputControls {
    output: Option<(usize, usize)>,
    regions: Vec<super::tool_output::Region>,
}

impl OutputRows {
    fn controls(
        &self,
        state: &AppState,
        content: Rect,
        top: usize,
        pinned: bool,
        ranges: &[(usize, usize)],
        lines: &mut [Line<'_>],
    ) -> OutputControls {
        use super::tool_output::{Pointer, PointerBudget, Source};

        let mut regions = Vec::new();
        let mut output = None;
        let pointer = Pointer::available(state) && !state.view.hide_tool_details;
        let mut budget = PointerBudget::new();
        // A pinned group header owns its entire row, including the arrow.
        let cards_top = top + usize::from(pinned);
        let bottom = top.saturating_add(usize::from(content.height));
        for row in self.cards.iter().rev() {
            let (start, end) = ranges[row.ordinal];
            if end <= cards_top {
                break;
            }
            if start >= bottom {
                continue;
            }
            if output.is_none()
                && state
                    .selected_tool
                    .is_none_or(|selected| selected == row.ordinal)
            {
                output = Some((row.entry, row.ordinal));
            }

            // Keep binding order identical to the final checked hit map.
            if pointer && content.width >= 10 && start >= cards_top {
                if let Some(after) = budget.after(state, row.entry, false) {
                    let arrow = Rect::new(content.x + 2, content.y + (start - top) as u16, 1, 1);
                    regions.push(row.region(arrow, false));
                    budget = after;
                }
            }
            let Some(clip) = &row.inspect else { continue };
            if clip.line < cards_top
                || clip.line >= bottom
                || !state.overlay.is_none()
                || !Source::can_offer_inspection(state, row.entry)
            {
                continue;
            }
            let after = if pointer {
                budget.after(state, row.entry, true)
            } else {
                None
            };
            let shortcut = if output == Some((row.entry, row.ordinal)) {
                let chord = transcript_shortcut(state, "", "Ctrl+X O", "");
                if chord.is_empty() {
                    if after.is_some() {
                        "Click inspect"
                    } else {
                        "Ctrl+P inspect tool"
                    }
                    .to_owned()
                } else {
                    format!("{chord} inspect")
                }
            } else if after.is_some() {
                "Click inspect".to_owned()
            } else {
                continue;
            };
            let Some(cells) = clip.paint(state, lines, content, top, &shortcut) else {
                continue;
            };
            if let Some(after) = after {
                regions.push(row.region(cells, true));
                budget = after;
            }
        }
        OutputControls { regions, output }
    }
}

fn render_transcript(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &Theme,
    preview: Option<&super::find::Preview<'_>>,
    interactive: bool,
) -> Option<Viewport> {
    use ratatui::widgets::{Scrollbar, ScrollbarOrientation, ScrollbarState};
    if area.width == 0 || area.height == 0 {
        return None;
    }
    let mut content = transcript_content(area, state);
    let scrollbar = transcript_scrollbar(area, state);
    let width = usize::from(content.width);
    let mut starts = Vec::with_capacity(state.transcript.len());
    let mut images = session_images::Layout::default();
    let mut outputs = OutputRows {
        content,
        screen: frame.area().as_size(),
        ..Default::default()
    };
    let (mut lines, card_ranges) =
        transcript_layout(state, width, theme, &mut starts, &mut images, &mut outputs);
    let total = lines.len();
    // Reserve only a spare row, leaving room for any startup warnings.
    // Keep it outside the transcript, search, selection and scrollback.
    if let Some(elapsed) = state.debug.startup_elapsed.filter(|_| {
        interactive
            && state.mini_replay.is_some()
            && total < usize::from(content.height)
            && state
                .transcript
                .iter()
                .all(|entry| matches!(entry, TranscriptEntry::Notice { .. }))
    }) {
        let label = format!("startup {}ms", elapsed.as_millis());
        if label.len() <= width {
            frame.render_widget(Span::styled(label, theme.muted_style()), content);
            content.y += 1;
            content.height -= 1;
        }
    }
    let height = usize::from(content.height);
    let focused = if preview.is_none() {
        state
            .find_focus
            .as_ref()
            .and_then(|focus| focus.resolve(state, width))
    } else {
        None
    };
    let hit = preview
        .and_then(|find| find.current.as_ref())
        .or(focused.as_ref());
    let found = hit.and_then(|selected| selected.paint(state, &starts, &mut lines, theme));
    let jump = state
        .pending_jump
        .and_then(|index| starts.get(index).copied())
        .or_else(|| {
            let index = state.viewport_entry?;
            let first = *starts.get(index)?;
            let end = starts.get(index + 1).copied().unwrap_or(total);
            let line = if hit.is_none() && !state.follow_latest {
                super::find::Hit::reflow_line(state, index, width, lines.get(first..end)?, theme)
                    .unwrap_or(state.viewport_line)
            } else {
                state.viewport_line
            };
            Some(first + line.min(end.saturating_sub(first + 1)))
        });
    // A quiet reply may disappear after the corresponding tool arrives.
    // Zero-row entries have the same start as their successor. Tool groups
    // share a start too, but keep their independent selection semantics.
    let cursor = state.navigation_cursor;
    let message = cursor.is_some_and(|index| {
        matches!(
            state.transcript.get(index),
            Some(TranscriptEntry::User { .. } | TranscriptEntry::Assistant { .. })
        )
    });
    let stale_jump = cursor.is_some_and(|index| {
        starts.get(index).is_none_or(|&start| {
            message && start >= starts.get(index + 1).copied().unwrap_or(total)
        })
    });
    let resume_follow = interactive
        && total <= height
        && hit.is_none()
        && state
            .collapsed_activity
            .as_ref()
            .is_some_and(|target| target.resume_after_collapse(state, outputs.screen, content));
    let mut top = if let Some(line) = found {
        line.saturating_sub(height / 2)
            .min(total.saturating_sub(height))
    } else if state.follow_latest || resume_follow {
        total.saturating_sub(height)
    } else {
        // A deliberate message jump can use up to one screen minus a row
        // below the last line. A wheel step moves from that actual top,
        // then the unused space shrinks as soon as content fills it.
        let padded = !stale_jump
            && state.selected_tool.is_none()
            && state.find_focus.is_none()
            && (message || state.viewport_padding > 0);
        let last = total.saturating_sub(if padded { 1 } else { height });
        let bottom = total.saturating_add(state.viewport_padding);
        jump.unwrap_or_else(|| bottom.saturating_sub(height.saturating_add(state.scroll_back)))
            .min(last)
    };
    if let Some(selected) = state.selected_tool.filter(|_| found.is_none()) {
        if let Some((start, end)) = card_ranges.get(selected) {
            let end = (*end).min(total);
            if *start < top {
                top = *start;
            } else if end > top.saturating_add(height) {
                top = end.saturating_sub(height.max(1));
            }
        }
    }
    let pinned = hit.is_none()
        && state.selected_tool.is_none()
        && outputs.open_group.is_some_and(|(index, end)| {
            outputs.groups[index].pin(&mut lines, top, end, content, theme, state.ascii_mini())
        });
    let OutputControls {
        mut regions,
        output,
    } = outputs.controls(state, content, top, pinned, &card_ranges, &mut lines);
    let selection = TextProjection::capture(state, content, top, &starts, &lines);
    let visible: Vec<Line<'static>> = lines.into_iter().skip(top).take(height).collect();
    frame.render_widget(
        Paragraph::new(Text::from(visible)).style(theme.base()),
        content,
    );
    if let Some(map) = &selection {
        state.selection.highlight(state, frame, map);
    }
    let (visible_images, image_hits) = images.paint(frame, content, state, theme, top);
    // Selection and thumbnails above see only actual content. The scrollbar
    // uses the current viewport extent, including any space after the tail.
    let extent = if top == 0 {
        total
    } else {
        total.max(top.saturating_add(height))
    };
    let track = if scrollbar && extent > height {
        let bar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None)
            .thumb_symbol(THUMB)
            .thumb_style(Style::new().fg(theme.accent))
            .track_symbol(Some("│"))
            .track_style(theme.border_style());
        let mut scroll = ScrollbarState::new(extent - height + 1)
            .position(top)
            .viewport_content_length(height);
        frame.render_stateful_widget(bar, area, &mut scroll);
        if state.accepts_scrollbar() {
            Track::painted(frame.buffer_mut(), area, extent)
        } else {
            None
        }
    } else {
        None
    };
    // Clamp the stored offset at the first visible line so reversing
    // direction immediately scrolls even after holding PageUp.
    let entry = starts
        .partition_point(|&start| start <= top)
        .checked_sub(1)
        .filter(|_| top < total);

    // Commands have no pointer coordinate to resolve competing summaries.
    // Include partial neighbors in the ambiguity check, require the one
    // remaining header (not just a trailing shortcut) to fit completely.
    let summary = if state.overlay.is_none() && !state.quiet_mini() {
        let mut visible = outputs.summaries.iter().filter(|row| {
            row.hint.offset == 0
                && row.hint.line < top.saturating_add(height)
                && starts.get(row.entry + 1).copied().unwrap_or(total) > top
        });
        visible.next().and_then(|row| {
            (visible.next().is_none() && row.hint.cells(content, top).is_some())
                .then_some((row.entry, row.fold))
        })
    } else {
        None
    };
    if !outputs.summaries.is_empty() && state.selectable_chat() && !state.quiet_mini() {
        for summary in outputs.summaries {
            if let Some(cells) = summary.hint.cells(content, top) {
                regions.push(super::tool_output::Region {
                    entry: summary.entry,
                    cells,
                    control: super::tool_output::Control::Summary { fold: summary.fold },
                });
            }
        }
    }
    // The palette has no pointer location. Count every visible generated
    // title, even a clipped neighbor or a thought-only Activity summary.
    let mut groups = Vec::new();
    let mut single_group = None;
    let mut seen = false;
    for header in outputs.groups {
        if let Some(line) = header.visible(top, content) {
            single_group = (!seen && header.has_cards && header.complete).then_some(line);
            seen = true;
            if header.has_cards {
                groups.push(line);
            }
        }
    }
    Some(Viewport {
        resume_follow,
        summary,
        groups,
        single_group,
        activity_open: outputs.open_group.is_some(),
        regions,
        output,
        selection,
        images: visible_images,
        image_hits: graphics::Targets {
            hits: image_hits,
            ..Default::default()
        },
        track,
        width,
        height,
        offset: total.saturating_sub(height.saturating_add(top)),
        padding: extent - total,
        stale_jump,
        entry,
        line: entry.map_or(0, |index| top - starts[index]),
    })
}

/// Build the complete, already-wrapped transcript lines and the line range of
/// each tool card (in tool-card ordinal order, matching
/// [`AppState::selected_tool`]).
pub fn transcript_lines(
    state: &AppState,
    width: usize,
    theme: &Theme,
) -> (Vec<Line<'static>>, Vec<(usize, usize)>) {
    transcript_layout(
        state,
        width,
        theme,
        &mut Vec::new(),
        &mut session_images::Layout::default(),
        &mut OutputRows::default(),
    )
}

pub(super) fn message_body(
    state: &AppState,
    text: &str,
    width: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    projected_body(state, text, width, theme, false)
}

fn projected_body(
    state: &AppState,
    text: &str,
    width: usize,
    theme: &Theme,
    live: bool,
) -> Vec<Line<'static>> {
    if state.view.markdown_source {
        render_text_block(text, width, theme.base(), &[])
    } else {
        markdown::render_projection(text, width, theme, state.view.diff_wrap, live)
    }
}

fn streaming_reply(state: &AppState, index: usize) -> bool {
    state.busy
        && state.transcript.len().checked_sub(1) == Some(index)
        && matches!(
            state.transcript.get(index),
            Some(TranscriptEntry::Assistant { message_id, .. })
                if state.stream_assistant == Some(*message_id)
        )
}

fn assistant_body(
    state: &AppState,
    index: usize,
    text: &str,
    width: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let streaming = streaming_reply(state, index);
    let mut body = projected_body(state, text, width, theme, streaming && !state.cancelling);
    if streaming {
        if body.last().is_some_and(|line| line.width() >= width) {
            body.push(Line::default());
        }
        append_cursor(
            &mut body,
            theme.accent,
            compact_prompts::Chrome::mini(state),
        );
    }
    body
}

/// Style only a visible thought. Use the same inert Markdown or source
/// projection as an answer, without registering any message actions.
fn reasoning_body(
    state: &AppState,
    text: &str,
    width: usize,
    theme: &Theme,
    streaming: bool,
) -> Vec<Line<'static>> {
    let chrome = compact_prompts::Chrome::mini(state);
    let rail = match width {
        0..=2 => "",
        3 => chrome.choose("│", "|"),
        _ => chrome.choose("│ ", "| "),
    };
    let gutter = Span::styled(rail, theme.muted_style());
    let available = width.saturating_sub(gutter.width()).max(1);
    let mut body = message_body(state, text, available, theme);
    // A fence header or fixed list prefix can be wider than a narrow
    // terminal. Fit it before adding the rail, keeping graphemes intact.
    if body.iter().any(|line| line.width() > available) {
        let mut fitted = Vec::with_capacity(body.len());
        for line in body {
            if line.width() > available {
                fitted.extend(markdown::wrap_line(line, available, WrapMode::Hard, &[]));
            } else {
                fitted.push(line);
            }
        }
        body = fitted;
    }
    let style = Style::new()
        .fg(theme.reasoning)
        .add_modifier(Modifier::ITALIC);
    for line in &mut body {
        if available == 1 && line.width() > available {
            *line = Line::from(chrome.choose("…", "~"));
        }
        for span in &mut line.spans {
            span.style = span.style.patch(style);
        }
    }
    if streaming {
        if body.last().is_some_and(|line| line.width() >= available) {
            body.push(Line::default());
        }
        append_cursor(&mut body, theme.reasoning, chrome);
    }
    if !rail.is_empty() {
        for line in &mut body {
            line.spans.insert(0, gutter.clone());
        }
    }
    body
}

/// The clipboard preserves the original Markdown. A partial summary must
/// therefore be opened before we can copy it, never silently shortened.
pub(super) fn check_summary_copy(
    state: &AppState,
    index: usize,
    text: &str,
) -> Result<(), &'static str> {
    use super::display::DiffWrap;
    if state.summary_reflow_pending {
        return Err("Wait for the summary to redraw, then retype /copy.");
    }
    let preview = state.summary_preview(index);
    let check_diff = !state.view.markdown_source
        && state.view.diff_wrap == DiffWrap::Off
        && (text.contains("```") || text.contains("~~~"));
    if !preview && !check_diff {
        return Ok(());
    }
    let theme = Theme::default();
    let width = state.transcript_width.max(1);
    let body = message_body(state, text, width, &theme);
    if preview && body.len() > MAX_COMPACTION_LINES {
        return Err(if state.fold_key("Ctrl+X C") == "Ctrl+X C" {
            "Ctrl+X C opens the summary. Then retype /copy."
        } else {
            "Choose Expanded in /settings compaction summaries, then retype /copy."
        });
    }
    // Truncated diff rows end in an ellipsis. Only compare these candidates
    // with the wrapped form, since a literal ellipsis can be part of a patch.
    if check_diff
        && body
            .iter()
            .any(|line| line.spans.iter().any(|span| span.content.ends_with('…')))
    {
        let full = render_markdown_with(text, width, &theme, DiffWrap::Column);
        if full.len() != body.len()
            || full.iter().zip(&body).any(|(a, b)| {
                a.spans
                    .iter()
                    .flat_map(|span| span.content.chars())
                    .ne(b.spans.iter().flat_map(|span| span.content.chars()))
            })
        {
            return Err("Turn on diff wrapping, then retype /copy.");
        }
    }
    Ok(())
}

/// Neither a summary preview nor a clipped diff may match or quote
/// an undisplayed tail. Use the same body geometry as the transcript.
pub(super) fn search_body<'a>(
    state: &AppState,
    text: &'a str,
    width: usize,
    summary: Option<usize>,
) -> std::borrow::Cow<'a, str> {
    search_projection(state, text, width, summary, false)
}

pub(super) fn search_reply<'a>(
    state: &AppState,
    index: usize,
    text: &'a str,
    width: usize,
) -> std::borrow::Cow<'a, str> {
    let live = streaming_reply(state, index) && !state.cancelling;
    search_projection(state, text, width, None, live)
}

fn search_projection<'a>(
    state: &AppState,
    text: &'a str,
    width: usize,
    summary: Option<usize>,
    live: bool,
) -> std::borrow::Cow<'a, str> {
    let preview = summary.is_some_and(|index| state.summary_preview(index));
    let clipped_diff = !state.view.markdown_source
        && state.view.diff_wrap == super::display::DiffWrap::Off
        && (text.contains("```") || text.contains("~~~"));
    let width = if summary.is_none() && state.mini_replay.is_some() {
        width.saturating_sub(2).max(1)
    } else {
        width
    };
    if !preview && !clipped_diff {
        return markdown::search_projection(text, state.view.markdown_source, live, width);
    }
    let theme = Theme::default();
    let body = projected_body(state, text, width, &theme, live);
    if !clipped_diff && body.len() <= MAX_COMPACTION_LINES {
        return markdown::search_projection(text, state.view.markdown_source, live, width);
    }
    let limit = if preview {
        MAX_COMPACTION_LINES
    } else {
        body.len()
    };
    let body = &body[..limit.min(body.len())];
    if let Some(shown) = markdown::table::preview(body, &theme) {
        return shown.into();
    }
    let mut shown = String::new();
    for line in body {
        if !shown.is_empty() {
            shown.push(' ');
        }
        for span in &line.spans {
            shown.push_str(&span.content);
        }
    }
    shown.into()
}

fn transcript_layout(
    state: &AppState,
    width: usize,
    theme: &Theme,
    starts: &mut Vec<usize>,
    images: &mut session_images::Layout,
    outputs: &mut OutputRows,
) -> (Vec<Line<'static>>, Vec<(usize, usize)>) {
    let width = width.max(1);
    let chrome = compact_prompts::Chrome::mini(state);
    if state.transcript.is_empty() {
        if let Some(limit) = state.mini_replay {
            let hint = if limit == 0 {
                chrome.choose(
                    "Replay off · Ctrl+R sessions",
                    "Replay off - Ctrl+R sessions",
                )
            } else {
                chrome.choose(
                    "/ commands · @ files · ! shell",
                    "/ commands - @ files - ! shell",
                )
            };
            return (
                vec![Line::from(Span::styled(hint, theme.muted_style()))],
                Vec::new(),
            );
        }
        return (
            welcome::lines(state, theme, width, usize::from(outputs.content.height)),
            Vec::new(),
        );
    }
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut card_ranges: Vec<(usize, usize)> = Vec::new();
    let total_entries = state.transcript.len();
    let turns = super::usage::turns::by_reply(state);
    let redo_hint = state.reviewable_turn().map(|(_, entry)| entry);
    let quiet = state.quiet_mini();
    let hidden = quiet.then(|| super::mini::quiet::hidden(state, 0, total_entries));
    let mut index = 0;
    while index < total_entries {
        let compact = state.mini_replay.is_some();
        if !out.is_empty() && !compact {
            out.push(Line::default());
        }
        let joined = state.join_live_shell(index, card_ranges.len());
        if joined {
            // Both entries keep their navigation anchors on the shell row.
            starts.push(out.len());
            index += 1;
        }
        let entry_index = index;
        let entry = &state.transcript[index];
        let is_last = index + 1 == total_entries;
        let group = if quiet {
            None
        } else {
            state.activity_group(index, card_ranges.len())
        };
        if let Some(group) = group {
            let line = out.len();
            let title = if group.low { "Activity" } else { "Explored" };
            let ordinal = card_ranges.len();
            let opened = state.open_activity.as_ref().is_some_and(|target| {
                target.covers(
                    state,
                    outputs.screen,
                    outputs.content,
                    index,
                    ordinal,
                    group.end,
                )
            });
            let ascii = state.ascii_mini();
            let mark = tool_caret(ascii, opened);
            let summary = format!("  {mark} {title} · {}", group.summary);
            // The activity summary consists only of generated counts.
            let summary = if ascii {
                summary.replace(" · ", " - ")
            } else {
                summary
            };
            out.push(Line::styled(
                clip_tool_label(&summary, width, ascii),
                theme.muted_style(),
            ));
            if opened {
                // Each card has already been verified as completed, paired
                // and collapsed. Keep thoughts out of this projection.
                for number in index..group.end {
                    let start = out.len();
                    starts.push(if number == index { line } else { start });
                    let TranscriptEntry::Tool(card) = &state.transcript[number] else {
                        continue;
                    };
                    render_tool_card(&mut out, card, state, false, number, width, theme);
                    if !card.output.is_empty() {
                        outputs.cards.push(OutputRow {
                            entry: number,
                            ordinal: card_ranges.len(),
                            inspect: None,
                        });
                    }
                    card_ranges.push((start, out.len()));
                }
            } else {
                starts.resize(group.end, line);
                card_ranges.resize(card_ranges.len() + group.cards, (line, line + 1));
            }
            if !state.view.hide_tool_details {
                if opened {
                    outputs.open_group = Some((outputs.groups.len(), out.len()));
                }
                outputs.groups.push(GroupHeader {
                    has_cards: group.cards > 0,
                    complete: Span::raw(summary).width() <= width,
                    entry: index,
                    ordinal,
                    end: group.end,
                    line,
                });
            }
            index = group.end;
            continue;
        }
        starts.push(out.len());
        index += 1;
        match entry {
            TranscriptEntry::User { text }
                if opencode_core::agent::starts_with_background_result(text) =>
            {
                let report = background_report::for_view(state, text);
                out.extend(render_text_block(
                    &report.label,
                    width,
                    report.style(theme),
                    &[Span::styled(chrome.choose("↳ ", "| "), theme.muted_style())],
                ));
            }
            TranscriptEntry::User { text } if state.prompt_folded(entry_index) => {
                let prefix = if compact {
                    chrome.choose("› ", "> ")
                } else {
                    "▌ you · "
                };
                let hint = format!("{prefix}{}", state.folded_prompt_label(text.len()));
                out.extend(render_text_block(&hint, width, theme.muted_style(), &[]));
            }
            TranscriptEntry::Assistant { message_id, .. }
                if hidden.as_ref().is_some_and(|ids| ids.contains(message_id)) => {}
            TranscriptEntry::Reasoning { .. } if quiet => {}
            TranscriptEntry::Assistant { text, .. } if compact => {
                let body = assistant_body(
                    state,
                    entry_index,
                    text,
                    width.saturating_sub(2).max(1),
                    theme,
                );
                for (index, mut line) in body.into_iter().enumerate() {
                    line.spans.insert(
                        0,
                        Span::styled(
                            if index == 0 {
                                chrome.choose("◆ ", "* ")
                            } else {
                                "  "
                            },
                            Style::new().fg(theme.accent),
                        ),
                    );
                    out.push(line);
                }
            }
            TranscriptEntry::User { text } => {
                let grouped = state.repeated_image_caption(entry_index, text, width).map(
                    |(caption, count)| {
                        // Every original part still has a transcript position.
                        index = entry_index + count;
                        starts.resize(index, out.len());
                        caption
                    },
                );
                let parts = prompt_parts::Parts::new(state, entry_index, text);
                let text = grouped.as_deref().unwrap_or(text);
                if compact {
                    out.extend(parts.render(
                        text,
                        width,
                        theme,
                        theme.base(),
                        Span::styled(chrome.choose("› ", "> "), Style::new().fg(theme.user)),
                    ));
                    continue;
                }
                out.push(Line::from(vec![
                    Span::styled(
                        "▌ ",
                        Style::new().fg(theme.user).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        if state.long_prompt(entry_index) {
                            let key = state.fold_key("Ctrl+X J");
                            if key.is_empty() {
                                "you".into()
                            } else {
                                std::borrow::Cow::Owned(format!("you · {key} to fold"))
                            }
                        } else {
                            "you".into()
                        },
                        Style::new().fg(theme.user).add_modifier(Modifier::BOLD),
                    ),
                ]));
                out.extend(parts.render(
                    text,
                    width,
                    theme,
                    Style::new().fg(theme.text),
                    Span::styled("▌ ", Style::new().fg(theme.user)),
                ));
                images.reserve(state, entry_index, width, &mut out);
            }
            TranscriptEntry::Assistant { text, .. } => {
                out.push(Line::from(vec![
                    Span::styled(
                        "◆ ",
                        Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        "assistant",
                        Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
                    ),
                ]));
                out.extend(assistant_body(state, entry_index, text, width, theme));
            }
            TranscriptEntry::Reasoning { .. } if state.view.hide_thinking => {
                let name = chrome.choose("┄ thinking hidden", "- thinking hidden");
                let separator = chrome.choose(" · ", " - ");
                let key =
                    transcript_shortcut(state, "session.thinking.toggle", "F6", "Ctrl+P thinking");
                let label = format!("{name}{separator}{key}");
                out.push(Line::styled(
                    if Span::raw(&label).width() <= width {
                        label
                    } else {
                        name.to_owned()
                    },
                    theme.muted_style(),
                ));
            }
            TranscriptEntry::Reasoning { .. } if !state.view.thought_visible() => {
                out.push(Line::styled(
                    chrome.choose("┄ thinking…", "- thinking~"),
                    theme.muted_style(),
                ));
            }
            TranscriptEntry::Reasoning { message_id, text } => {
                let streaming =
                    state.busy && is_last && state.stream_reasoning == Some(*message_id);
                out.push(Line::from(Span::styled(
                    chrome.choose("┄ thinking", "- thinking"),
                    Style::new()
                        .fg(theme.reasoning)
                        .add_modifier(Modifier::ITALIC),
                )));
                out.extend(reasoning_body(state, text, width, theme, streaming));
            }
            TranscriptEntry::Tool(card) => {
                let ordinal = card_ranges.len();
                let start = out.len();
                let selected = state.selected_tool == Some(ordinal);
                // Keep ordinal positions so explicit tool navigation can
                // still inspect any hidden card, including failed calls.
                if !quiet
                    || selected
                    || matches!(card.status, ToolStatus::Error | ToolStatus::Cancelled)
                    || card.message_id.is_none()
                {
                    let inspect = render_tool_card(
                        &mut out,
                        card,
                        state,
                        selected,
                        entry_index,
                        width,
                        theme,
                    );
                    if joined {
                        let thought = if state.ascii_mini() {
                            " - 1 thought"
                        } else {
                            " · 1 thought"
                        };
                        if let Some(line) = out.get_mut(start) {
                            if line.width() + Span::raw(thought).width() <= width {
                                line.spans.push(Span::styled(thought, theme.muted_style()));
                            }
                        }
                    }
                    if card.status.has_result() && !card.output.is_empty() {
                        outputs.cards.push(OutputRow {
                            entry: entry_index,
                            ordinal,
                            inspect,
                        });
                    }
                    images.reserve(state, entry_index, width, &mut out);
                }
                card_ranges.push((start, out.len()));
            }
            TranscriptEntry::TurnSummary(summary) => {
                if summary.visible(state) {
                    let line = summary.line(width, state.monochrome(), false);
                    if !line.is_empty() {
                        out.push(Line::styled(line, theme.muted_style()));
                    }
                }
            }
            TranscriptEntry::Notice { kind, text } => {
                render_notice(&mut out, *kind, text, width, theme, chrome);
                if redo_hint == Some(entry_index) {
                    let hint = chrome.choose(
                        "  Ctrl+P → Redo turn or /redo turn before new work, changing chats or exit.",
                        "  Ctrl+P > Redo turn or /redo turn before new work, changing chats or exit.",
                    );
                    out.extend(markdown::wrap_line(
                        Line::styled(hint, theme.muted_style()),
                        width,
                        WrapMode::Word,
                        &[Span::raw("  ")],
                    ));
                }
            }
            TranscriptEntry::Compaction { summary } => {
                let line = out.len();
                let title =
                    Span::raw(chrome.choose("⟳ context compacted", "= context compacted")).width();
                if state.summary_folded(entry_index) {
                    let mut label = chrome
                        .choose(
                            "⟳ context compacted · summary folded",
                            "= context compacted - summary folded",
                        )
                        .to_owned();
                    let key = state.fold_key("Ctrl+X C");
                    if !key.is_empty() || state.view.mouse_capture {
                        label.push_str(chrome.choose(" · ", " - "));
                        label.push_str(if key.is_empty() {
                            "Click to expand"
                        } else {
                            &key
                        });
                    }
                    let full = Span::raw(label.as_str()).width();
                    outputs.summaries.push(SummaryControl {
                        entry: entry_index,
                        fold: false,
                        hint: OutputHint {
                            line,
                            offset: 0,
                            width: if full <= width { full } else { title },
                        },
                    });
                    out.push(Line::styled(label, theme.muted_style()));
                    continue;
                }
                out.push(Line::from(vec![
                    Span::styled(
                        chrome.choose("⟳ ", "= "),
                        Style::new()
                            .fg(theme.secondary)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        "context compacted",
                        Style::new()
                            .fg(theme.secondary)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]));
                let mut body = message_body(state, summary, width, theme);
                let clipped =
                    state.summary_preview(entry_index) && body.len() > MAX_COMPACTION_LINES;
                // A complete short preview can already be folded by clicking
                // its title. An omitted tail needs a first click to reveal it.
                outputs.summaries.push(SummaryControl {
                    entry: entry_index,
                    fold: !clipped,
                    hint: OutputHint {
                        line,
                        offset: 0,
                        width: title,
                    },
                });
                if clipped {
                    let hidden = body.len() - MAX_COMPACTION_LINES;
                    body.truncate(MAX_COMPACTION_LINES);
                    let prefix = if chrome.compact() {
                        format!("  ~ {hidden} more summary lines - ")
                    } else {
                        format!("  … {hidden} more summary lines · ")
                    };
                    let key = state.fold_key("Ctrl+X C");
                    let action = if !key.is_empty() {
                        format!("{key} to expand")
                    } else if state.view.mouse_capture {
                        "Click to expand".to_owned()
                    } else {
                        "/settings compaction summaries".to_owned()
                    };
                    if state.view.mouse_capture {
                        outputs.summaries.push(SummaryControl {
                            entry: entry_index,
                            fold: false,
                            hint: OutputHint {
                                line: out.len() + body.len(),
                                offset: Span::raw(prefix.as_str()).width(),
                                width: Span::raw(action.as_str()).width(),
                            },
                        });
                    }
                    body.push(Line::from(Span::styled(
                        format!("{prefix}{action}"),
                        theme.muted_style(),
                    )));
                }
                for line in body {
                    let mut muted = line;
                    muted.style = muted.style.patch(Style::new().fg(theme.muted));
                    out.push(muted);
                }
            }
        }
        if let Some(turn) = turns.get(&entry_index) {
            turn_tokens::append(&mut out, turn, state, width, theme);
        }
    }
    (out, card_ranges)
}

fn append_cursor(lines: &mut Vec<Line<'static>>, color: Color, chrome: compact_prompts::Chrome) {
    let cursor = Span::styled(
        chrome.choose("▌", "|"),
        Style::new().fg(color).add_modifier(Modifier::BOLD),
    );
    if let Some(last) = lines.last_mut() {
        last.spans.push(cursor);
    } else {
        lines.push(Line::from(cursor));
    }
}

fn render_notice(
    out: &mut Vec<Line<'static>>,
    kind: NoticeKind,
    text: &str,
    width: usize,
    theme: &Theme,
    chrome: compact_prompts::Chrome,
) {
    let (glyph, color) = match kind {
        NoticeKind::Info => (chrome.choose("·", "."), theme.secondary),
        NoticeKind::Success => (chrome.choose("✓", "+"), theme.success),
        NoticeKind::Warning => ("!", theme.warning),
        NoticeKind::Error => (chrome.choose("✗", "x"), theme.error),
    };
    let style = Style::new().fg(color);
    if let Some((heading, output)) = text.split_once('\n') {
        render_notice(out, kind, heading, width, theme, chrome);
        for row in output.lines() {
            out.extend(markdown::wrap_line(
                Line::from(Span::styled(format!("  {row}"), theme.base())),
                width,
                WrapMode::Hard,
                &[Span::raw("  ")],
            ));
        }
        return;
    }
    let line = Line::from(vec![
        Span::styled(format!("{glyph} "), style.add_modifier(Modifier::BOLD)),
        Span::styled(text.to_owned(), style),
    ]);
    out.extend(markdown::wrap_line(
        line,
        width,
        WrapMode::Word,
        &[Span::raw("  ")],
    ));
}

// Core tool names and provider-facing MCP IDs use this alphabet. Keep
// unrecognized input in the original call for matching, off the terminal.
fn tool_heading(name: &str) -> &str {
    if name.is_empty()
        || name.len() > 128
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        || (name != "request_secret" && super::editor::sensitive_line(name))
    {
        "tool"
    } else {
        name
    }
}

fn tool_caret(ascii: bool, expanded: bool) -> &'static str {
    match (ascii, expanded) {
        (true, true) => "v",
        (true, false) => ">",
        (false, true) => "▾",
        (false, false) => "▸",
    }
}

fn clip_tool_label(text: &str, width: usize, ascii: bool) -> String {
    let mut clipped = truncate_display(text, width);
    // Change only the one-cell truncation mark added by truncate_display.
    if ascii && clipped != text && clipped.ends_with('…') {
        clipped.pop();
        clipped.push('~');
    }
    clipped
}

fn render_tool_card(
    out: &mut Vec<Line<'static>>,
    card: &ToolCard,
    state: &AppState,
    selected: bool,
    entry: usize,
    width: usize,
    theme: &Theme,
) -> Option<OutputClip> {
    let now = Instant::now();
    let worker = state.active_worker_at(entry);
    let ascii = state.ascii_mini();
    let separator = if ascii { " - " } else { " · " };
    let more = if ascii { "~" } else { "…" };
    let (glyph, glyph_style) = match card.status {
        ToolStatus::Running => (
            activity_glyph(state).to_owned(),
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ),
        ToolStatus::Unknown => ("?".to_owned(), theme.muted_style()),
        ToolStatus::Cancelled => (
            if ascii { "!" } else { "⊘" }.to_owned(),
            Style::new().fg(theme.warning).add_modifier(Modifier::BOLD),
        ),
        ToolStatus::Completed if worker => (
            activity_glyph(state).to_owned(),
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ),
        ToolStatus::Completed => (
            if ascii { "+" } else { "✓" }.to_owned(),
            Style::new().fg(theme.success).add_modifier(Modifier::BOLD),
        ),
        ToolStatus::Error => (
            if ascii { "x" } else { "✗" }.to_owned(),
            Style::new().fg(theme.error).add_modifier(Modifier::BOLD),
        ),
    };
    let caret = if state.view.hide_tool_details {
        if ascii {
            "."
        } else {
            "·"
        }
    } else {
        tool_caret(ascii, card.expanded)
    };
    let mut spans: Vec<Span<'static>> = vec![
        Span::styled(
            format!("  {caret} "),
            Style::new()
                .fg(if selected { theme.accent } else { theme.muted })
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("{glyph} "), glyph_style),
    ];
    let prefix = spans.iter().map(Span::width).sum::<usize>();
    let heading = tool_heading(&card.name);
    let status_text = match card.status {
        ToolStatus::Running => match card.elapsed_ms(now) {
            Some(ms) => {
                let mut label = format!(" · running {:.1}s", ms as f64 / 1000.0);
                if let Some(reading) = state.progress_reading(entry) {
                    let sample = format!(" · {reading}");
                    if heading == card.name
                        && prefix
                            + heading.len().max(4)
                            + Span::raw(label.as_str()).width()
                            + Span::raw(sample.as_str()).width()
                            <= width
                    {
                        label.push_str(&sample);
                    }
                }
                label
            }
            None => " · running".to_owned(),
        },
        ToolStatus::Unknown if card.conflicting_call => " · Shared ID, outcome unknown".to_owned(),
        ToolStatus::Unknown => " · Outcome unknown".to_owned(),
        ToolStatus::Cancelled => {
            let mut label = " · cancelled".to_owned();
            if let Some(ms) = card.elapsed_ms(now) {
                let time = format!(" {:.1}s", ms as f64 / 1000.0);
                // Leave space for the clipped tool heading on narrow screens.
                if prefix + 4 + Span::raw(label.as_str()).width() + time.len() <= width {
                    label.push_str(&time);
                }
            }
            label
        }
        ToolStatus::Completed if worker => " · Worker active".to_owned(),
        ToolStatus::Error | ToolStatus::Completed if card.exit_code.is_some() => {
            let code = card.exit_code.unwrap_or_default();
            let status = if code == 0 {
                format!(" · exit {code}")
            } else {
                format!(" · failed · exit {code}")
            };
            let elapsed = card
                .elapsed_ms(now)
                .map(|ms| format!(" · {:.1}s", ms as f64 / 1000.0))
                .unwrap_or_default();
            let room = width.saturating_sub(prefix + 4);
            if Span::raw(status.as_str()).width() > room {
                let compact = format!(" · exit {code}");
                if Span::raw(compact.as_str()).width() <= room {
                    compact
                } else if code == 0 {
                    " · done".to_owned()
                } else {
                    " · failed".to_owned()
                }
            } else if Span::raw(status.as_str()).width() + Span::raw(elapsed.as_str()).width()
                <= room
            {
                status + &elapsed
            } else {
                status
            }
        }
        ToolStatus::Completed => match card.elapsed_ms(now) {
            Some(ms) => format!(" · {:.1}s", ms as f64 / 1000.0),
            None => String::new(),
        },
        ToolStatus::Error => match card.elapsed_ms(now) {
            Some(ms) => format!(" · failed {:.1}s", ms as f64 / 1000.0),
            None => " · failed".to_owned(),
        },
    };
    // This span contains only generated statuses, elapsed time and checked
    // numeric readings. Never transform arguments, paths or tool output.
    let status_text = if ascii {
        status_text.replace(" · ", separator)
    } else {
        status_text
    };
    let status_text = tool_header::fit(
        status_text,
        card,
        worker,
        heading,
        width.saturating_sub(prefix),
        separator,
    );
    let fixed = prefix + Span::raw(status_text.as_str()).width();
    spans.push(Span::styled(
        clip_tool_label(heading, width.saturating_sub(fixed), ascii),
        Style::new().fg(theme.text).add_modifier(Modifier::BOLD),
    ));
    if !state.view.hide_tool_details && !worker && !card.argument_label.is_empty() {
        let fixed = fixed + 1 + heading.len();
        let room = width.saturating_sub(fixed).min(72);
        if room >= 3 {
            let mut target = Span::raw(card.argument_label.as_ref());
            if target.width() > room {
                let mut clipped = String::new();
                let mut used = 1;
                for cluster in target.styled_graphemes(Style::new()) {
                    used += Span::raw(cluster.symbol).width();
                    if used > room {
                        break;
                    }
                    clipped.push_str(cluster.symbol);
                }
                clipped.push_str(more);
                target = Span::raw(clipped);
            }
            spans.push(Span::styled(
                format!(" {}", target.content),
                theme.muted_style(),
            ));
        }
    }
    spans.push(Span::styled(
        status_text,
        Style::new().fg(match card.status {
            ToolStatus::Cancelled => theme.warning,
            ToolStatus::Error => theme.error,
            _ => theme.muted,
        }),
    ));
    if state.view.hide_tool_details {
        let binding =
            transcript_shortcut(state, "session.tool.details", "F7", "Ctrl+P tool details");
        let mut label = format!("{separator}details hidden");
        let full = format!("{label}{separator}{binding}");
        let remaining = width.saturating_sub(spans.iter().map(Span::width).sum::<usize>());
        if Span::raw(full.as_str()).width() <= remaining {
            label = full;
        } else if Span::raw(label.as_str()).width() > remaining {
            label = format!("{separator}hidden");
        }
        if Span::raw(label.as_str()).width() <= remaining {
            spans.push(Span::styled(label, theme.muted_style()));
        }
    }
    if matches!(card.name.as_str(), "todowrite" | "question") {
        let used = spans.iter().map(Span::width).sum::<usize>() + Span::raw(separator).width();
        let room = width.saturating_sub(used);
        if let Some(label) = card.task_label(state, entry, room).or_else(|| {
            card.question_label(state, entry)
                .filter(|text| text.len() <= room)
        }) {
            spans.push(Span::styled(
                format!("{separator}{label}"),
                theme.muted_style(),
            ));
        }
    }
    if let Some((paths, count, lines)) = card.patch_labels(state, entry) {
        let remaining = width.saturating_sub(spans.iter().map(Span::width).sum::<usize>());
        // A clipped path could look like another file. Prefer an accurate
        // count on narrow layouts, keeping the status and payload size.
        let separator_width = Span::raw(separator).width();
        let label_width = |label: &str| separator_width + Span::raw(label).width();
        let labels_start = spans.len();
        if !paths.is_empty() && paths.iter().map(|s| label_width(s)).sum::<usize>() <= remaining {
            for path in paths {
                spans.push(Span::styled(
                    format!("{separator}{path}"),
                    theme.muted_style(),
                ));
            }
        } else if label_width(count) <= remaining {
            spans.push(Span::styled(
                format!("{separator}{count}"),
                theme.muted_style(),
            ));
        }
        // A line total must never displace a filename or stand alone.
        let labels = &spans[labels_start..];
        if let Some(delta) = lines.filter(|delta| {
            !labels.is_empty()
                && labels.iter().map(Span::width).sum::<usize>() + label_width(delta) <= remaining
        }) {
            spans.push(Span::styled(
                format!("{separator}{delta}"),
                theme.muted_style(),
            ));
        }
    }
    if card.suggest_saved_review(state, entry) {
        let cue = Span::styled(
            format!("{separator}check /diff session"),
            theme.muted_style(),
        );
        if spans.iter().map(Span::width).sum::<usize>() + cue.width() <= width {
            spans.push(cue);
        }
    }
    if !worker {
        if let Some(request) = card
            .requested_patch(state, entry)
            .filter(|label| !ascii || label.is_ascii())
        {
            let cue = Span::styled(format!("{separator}{request}"), theme.muted_style());
            if spans.iter().map(Span::width).sum::<usize>() + cue.width() <= width {
                spans.push(cue);
            }
        }
    }
    // A split pane can briefly be narrower than the six-cell gutter.
    // Keep the disclosure marker at its usual column during a resize.
    if width < prefix {
        spans[0].content = spans[0]
            .content
            .chars()
            .take(width)
            .collect::<String>()
            .into();
        spans[1].content = spans[1]
            .content
            .chars()
            .take(width.saturating_sub(4))
            .collect::<String>()
            .into();
    }
    let mut header = Line::from(spans);
    if selected {
        let padding = width.saturating_sub(header.width());
        if padding > 0 {
            header.spans.push(Span::styled(
                " ".repeat(padding),
                Style::new().bg(theme.selection_bg),
            ));
        }
        header.style = Style::new().bg(theme.selection_bg);
    }
    out.push(header);
    if !card.expanded || state.view.hide_tool_details {
        return None;
    }
    if card.status == ToolStatus::Unknown {
        out.push(Line::styled(
            clip_tool_label(
                if card.conflicting_call {
                    "    Different calls shared an ID. Check the current state before retrying."
                } else {
                    "    No result is available. Check the current state before retrying."
                },
                width,
                ascii,
            ),
            theme.muted_style(),
        ));
        return None;
    }

    if let Some(diff) = &card.diff {
        out.push(Line::from(Span::styled(
            "    diff",
            Style::new()
                .fg(theme.accent_soft)
                .add_modifier(Modifier::BOLD),
        )));
        out.extend(render_diff_with(diff, width, theme, state.view.diff_wrap));
    }
    let errors = state.current_file_errors(entry, card);
    if !errors.is_empty() {
        out.push(Line::styled(
            clip_tool_label(
                &format!(
                    "    Current file errors{separator}{}",
                    state.short_hint("diagnostics.list", "Ctrl+X L", "/problems")
                ),
                width,
                ascii,
            ),
            theme.muted_style(),
        ));
        for issue in errors {
            let row = format!(
                "    Error [{}:{}] {}",
                issue.line, issue.column, issue.message
            );
            out.push(Line::styled(
                clip_tool_label(&row, width, ascii),
                Style::new().fg(theme.error),
            ));
        }
    }
    if card.status == ToolStatus::Running {
        if card.progress.is_empty() {
            out.push(Line::from(Span::styled(
                format!("    running{more}"),
                Style::new().fg(theme.muted).add_modifier(Modifier::ITALIC),
            )));
        } else {
            let plain;
            let progress = if ascii && card.has_mcp_readings(state) {
                plain = card
                    .progress
                    .replace(" · ", separator)
                    .replace(" → ", " > ");
                &plain
            } else {
                &card.progress
            };
            out.extend(render_text_block(
                progress,
                width,
                Style::new().fg(theme.muted).add_modifier(Modifier::ITALIC),
                &[Span::raw("    ")],
            ));
        }
        return None;
    }
    if !card.images.is_empty() {
        for image in &card.images {
            let label = match super::media::safe_name(image.name.as_deref()) {
                Some(name) => format!("    [image: {name}]"),
                None => "    [image]".to_owned(),
            };
            out.push(Line::from(Span::styled(
                label,
                Style::new().fg(theme.accent_soft),
            )));
        }
    }
    let mut inspect = None;
    if !card.output.is_empty() {
        // Only the typed header says the shell stopped. Retained command
        // output, including any notice-like text, is ordinary inert data.
        let stopped = card.stopped_shell();
        let output_style = if stopped {
            Style::new().fg(theme.text)
        } else if card.status == ToolStatus::Cancelled {
            Style::new().fg(theme.warning)
        } else if card.is_error {
            Style::new().fg(theme.error)
        } else {
            Style::new().fg(theme.text)
        };
        let prefix = [Span::raw("    ")];
        let (mut lines, hidden) = if stopped {
            markdown::preview_text_tail(
                &card.output,
                width,
                output_style,
                &prefix,
                STOPPED_SHELL_LINES,
            )
        } else {
            markdown::preview_text_block(
                &card.output,
                width,
                output_style,
                &prefix,
                MAX_TOOL_OUTPUT_LINES,
            )
        };
        if hidden > 0 {
            let direction = if stopped { "earlier" } else { "more" };
            inspect = Some(OutputClip {
                line: out.len() + lines.len(),
                hidden,
                direction,
            });
            lines.push(Line::from(Span::styled(
                format!("    {more} {hidden} {direction} output lines (view capped)"),
                Style::new().fg(theme.muted).add_modifier(Modifier::ITALIC),
            )));
        }
        out.extend(lines);
    } else if card.diff.is_none() && card.images.is_empty() {
        out.push(Line::from(Span::styled(
            "    (no output)",
            Style::new().fg(theme.muted).add_modifier(Modifier::ITALIC),
        )));
    }
    if card.truncated {
        out.push(Line::from(Span::styled(
            format!("    {more} output truncated by the runtime"),
            Style::new()
                .fg(theme.warning)
                .add_modifier(Modifier::ITALIC),
        )));
    }
    inspect
}

mod welcome;

// ---------------------------------------------------------------------------
// Composer
// ---------------------------------------------------------------------------

mod composer;
pub(super) use composer::EmojiCells;

/// Keep every file number visible in a normal terminal. The batch is
/// capped at eight files and uses no more than four rows.
fn file_columns(width: usize) -> usize {
    (width / 26).clamp(2, 4)
}

fn compact_prompt(state: &AppState) -> bool {
    state.mini_replay.is_some()
        && !state.has_files()
        && state.queued().is_none()
        && state.steer_label().is_none()
}

// Size the private Mini editor and its painted selection grid together.
fn composer_row_limit(state: &AppState) -> usize {
    if state.mini_replay.is_some() {
        6
    } else {
        MAX_COMPOSER_ROWS
    }
}

fn composer_height(state: &AppState, width: u16) -> u16 {
    if width < 4 {
        return 1;
    }
    let inner = usize::from(width.saturating_sub(2)).max(1);
    let visible = state
        .editor_layout(inner)
        .rows
        .len()
        .clamp(1, composer_row_limit(state));
    if compact_prompt(state) {
        // Mini has no bottom border on which to show the current context.
        return visible as u16 + u16::from(state.context_hint().is_some());
    }
    let file_rows = if state.inline_attachments(inner) {
        0
    } else {
        state
            .pending_files
            .iter()
            .len()
            .div_ceil(file_columns(inner))
    };
    let delivery = state
        .session_id
        .is_some_and(|s| state.followups.delivery_pending(s));
    let queued_rows = state.waiting_count().min(if delivery { 1 } else { 2 })
        + usize::from(state.steer_label().is_some());
    u16::try_from(visible + 2 + file_rows + queued_rows).unwrap_or(u16::MAX)
}

const PREVIEW_HEIGHT: u16 = 3;

/// Budget for every row before starting a decode. Leave room for the
/// status, tabs, footer and at least six lines of transcript.
pub(super) fn fits_prompt_images(state: &AppState, area: Rect) -> bool {
    if area.width < 44 || !state.overlay.is_none() || !state.can_preview_images() {
        return false;
    }
    let columns = file_columns(usize::from(area.width - 2));
    let rows = state.pending_files.iter().len().div_ceil(columns) as u16;
    area.height
        .saturating_sub(composer_height(state, area.width))
        >= 9 + rows * PREVIEW_HEIGHT
}

fn queue_header(state: &AppState, session: uuid::Uuid, count: usize, width: u16) -> String {
    let status = if state.followups.running(session) {
        "queued"
    } else {
        "paused"
    };
    let mut label = format!("{count} {status} · ");
    if width < 48
        || !state.prompt_available()
        || state.overlay.is_modal()
        || state.worker_parent.is_some()
        || state.leader_pending()
        || state.terminals.focused()
        || state.status_location().is_some()
    {
        return label;
    }

    // Keep each action intact. A palette route already names the command.
    let mut append = |hint: &str| {
        if Span::raw(label.as_str()).width() + Span::raw(hint).width() <= usize::from(width) {
            label.push_str(hint);
        }
    };
    if let Some(key) = state.queue_review_hint(session) {
        let verb = if key.contains(" → ") { "" } else { " edit" };
        append(&format!("{key}{verb} · "));
    }
    // Ctrl+K pauses instead of restoring when the composer is occupied.
    if width >= 68
        && state.overlay.is_none()
        && state.composer.is_empty()
        && !state.has_files()
        && !state.composer.has_recall_draft()
        && state.keymap.retain_help("Ctrl+K")
    {
        append("Ctrl+K restore · ");
    }
    label
}

fn render_composer(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &Theme,
    images: Option<&super::thumbnail::PromptImages>,
    mut image_hits: Option<&mut graphics::Targets>,
    mut labels: Option<&mut super::queue::Labels>,
) -> Option<Box<ComposerTargets>> {
    if area.height == 0 || area.width == 0 {
        return None;
    }
    let compact = compact_prompt(state);
    let chrome = compact_prompts::Chrome::mini(state);
    let focused = (!state.busy || !state.composer.is_empty())
        && !state.terminals.focused()
        && state.overlay.is_none()
        && state.pending_permission.is_none()
        && state.pending_question.is_none()
        && state.pending_secret.is_none();
    // A typed bang owns an actual local shell editor. Do not infer
    // this from draft text, which can also come from paste or recall.
    let shell = matches!(state.user_shell, UserShell::Editing | UserShell::Running);
    let accent = if shell { theme.secondary } else { theme.accent };
    if (!compact && area.height < 3) || area.width < 4 {
        if shell {
            frame.render_widget(
                Span::styled("!", Style::new().fg(accent).add_modifier(Modifier::BOLD)),
                area,
            );
            if area.width < 2 {
                return None;
            }
            return composer::draw(
                frame,
                Rect::new(area.x + 1, area.y, area.width - 1, area.height),
                state,
                theme,
                focused,
            );
        }
        if !state.composer.is_empty() || state.inline_attachments(usize::from(area.width)) {
            return composer::draw(frame, area, state, theme, focused);
        }
        let placeholder = if state.busy {
            if state.cancelling {
                "cancelling…"
            } else {
                "running… (Esc to cancel)"
            }
        } else {
            "Type a prompt…"
        };
        frame.render_widget(Span::styled(placeholder, theme.muted_style()), area);
        if focused {
            frame.set_cursor_position(area.as_position());
        }
        return None;
    }
    let border_style = if focused {
        Style::new()
            .fg(if shell { accent } else { theme.border_focus })
            .bg(theme.ink)
    } else {
        Style::new().fg(theme.border).bg(theme.ink)
    };
    let title = if state.worker_parent.is_some() {
        " worker transcript · view-only ".to_owned()
    } else if state.user_shell == UserShell::Editing {
        " ! shell · local only ".to_owned()
    } else if state.user_shell == UserShell::ChangingDirectory {
        " /cd · changing directory… ".to_owned()
    } else if state.user_shell == UserShell::Running {
        if state.cancelling {
            " ! shell · cancelling… ".to_owned()
        } else {
            " ! shell · running… ".to_owned()
        }
    } else if state.busy {
        if state.cancelling {
            " prompt · cancelling… ".to_owned()
        } else if state.goal_active() {
            " goal running · /goal pause ".to_owned()
        } else {
            " prompt · running… ".to_owned()
        }
    } else if state.has_fast_prefix() {
        " Fast · estimated 2× token cost · Enter to review ".to_owned()
    } else if state.has_files() {
        let mut title = format!(" {} staged ", state.pending_files.iter().len());
        let browse = state
            .staged_media_key()
            .map(|key| format!("· {key} view "))
            .unwrap_or_else(|| "· Ctrl+P draft attachments ".to_owned());
        let width = usize::from(area.width.saturating_sub(3));
        for label in [browse.as_str(), "· /detach N "] {
            if Span::raw(&title).width() + Span::raw(label).width() <= width {
                title.push_str(label);
            }
        }
        title
    } else if state.overlay.is_completion() {
        " prompt · completion open ".to_owned()
    } else {
        " prompt ".to_owned()
    };
    let block = Block::new()
        .borders(Borders::ALL)
        .border_style(border_style)
        .style(Style::new().bg(theme.ink))
        .title(Line::from(vec![
            Span::styled(
                chrome.choose("◆", "*"),
                Style::new().fg(accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                if chrome.compact() {
                    chrome.label(&title)
                } else {
                    title
                },
                Style::new().fg(if shell { accent } else { theme.accent_soft }),
            ),
        ]));
    let block = if chrome.compact() {
        block.border_set(compact_prompts::ASCII_BORDER)
    } else {
        block
    };
    let hint = |label: String| {
        Line::styled(
            truncate_display(&label, usize::from(area.width.saturating_sub(2))),
            theme.muted_style(),
        )
    };
    let mut inner = if compact {
        let glyph = if state.user_shell == UserShell::Off {
            chrome.choose("› ", "> ")
        } else {
            "! "
        };
        frame.render_widget(Block::new().style(Style::new().bg(theme.ink)), area);
        let mut inner = Rect::new(area.x + 2, area.y, area.width - 2, area.height);
        if let Some(label) = state
            .context_hint_for(usize::from(inner.width))
            .filter(|_| area.height > 1)
        {
            // Keep Mini's input and insertion cursor anchored above the
            // footer when a new file or folded paste adds a shortcut.
            frame.render_widget(hint(label), Rect::new(inner.x, inner.y, inner.width, 1));
            inner.y += 1;
            inner.height -= 1;
        }
        frame.render_widget(
            Span::styled(glyph, Style::new().fg(accent).add_modifier(Modifier::BOLD)),
            Rect::new(area.x, inner.y, 2, 1),
        );
        inner
    } else {
        let block = if let Some(label) =
            state.context_hint_for(usize::from(area.width.saturating_sub(2)))
        {
            block.title_bottom(hint(label))
        } else {
            block
        };
        let inner = block.inner(area);
        frame.render_widget(block, area);
        inner
    };
    if inner.height == 0 || inner.width == 0 {
        return None;
    }
    let mut queue_visible = false;
    let mut front_visible = false;
    if let Some((_, count)) = state.steer_label().filter(|_| inner.height > 1) {
        // Only a complete label is actionable. The instruction itself stays
        // inside the review. An active draft still owns the editor.
        let control = if count == 1 {
            "Pending steer".to_owned()
        } else {
            format!("Last pending steer ({count})")
        };
        if control.len() <= usize::from(inner.width) {
            let mut style = Style::new().fg(theme.accent_soft);
            if let Some(hits) = labels.as_deref_mut() {
                hits[super::queue::STEER_LABEL] =
                    Some(Rect::new(inner.x, inner.y, control.len() as u16, 1));
                style = style.add_modifier(Modifier::UNDERLINED);
            }
            frame.render_widget(
                Span::styled(control, style),
                Rect::new(inner.x, inner.y, inner.width, 1),
            );
            inner.y += 1;
            inner.height -= 1;
        }
    }
    if state
        .session_id
        .is_some_and(|s| state.followups.delivery_pending(s))
    {
        // Keep the reserved prompt private until it is delivered or
        // withdrawn. A separate count leads only to read-only browsing.
        let waiting = state.waiting_count();
        let count = format!("{waiting} paused");
        if waiting > 0 && inner.height > 1 && count.len() <= usize::from(inner.width) {
            let mut style = Style::new().fg(theme.accent_soft);
            if let Some(hits) = labels.as_deref_mut() {
                hits[super::queue::WAITING_LABEL] =
                    Some(Rect::new(inner.x, inner.y, count.len() as u16, 1));
                style = style.add_modifier(Modifier::UNDERLINED);
            }
            let hint = if state.steer_label().is_some() {
                let key = state.key_hint("session.queued_prompts", "Ctrl+X Q");
                if key.is_empty() {
                    String::new()
                } else {
                    format!(" · {key} review")
                }
            } else {
                " · waiting for delivery".to_owned()
            };
            frame.render_widget(
                Line::from(vec![
                    Span::styled(count, style),
                    Span::styled(hint, theme.muted_style()),
                ]),
                Rect::new(inner.x, inner.y, inner.width, 1),
            );
            inner.height -= 1;
            inner.y += 1;
        }
    } else if let (Some(queue), Some(session)) = (state.queued(), state.session_id) {
        for (index, draft) in queue.iter().take(2).enumerate() {
            if inner.height <= 1 {
                break;
            }
            let Some(summary) = state
                .followups
                .summary(session, index, state.view.paste_summary)
            else {
                break;
            };
            let label = if index > 0 {
                "  2 · ".to_owned()
            } else {
                queue_header(state, session, queue.len(), inner.width)
            };
            let width = usize::from(inner.width);
            let preview = summary
                .chars()
                .take(width)
                .map(|ch| if ch.is_control() { ' ' } else { ch })
                .collect::<String>();
            // Only the count or row number is a control. Keep previews
            // and the keyboard restore hint outside the clickable area.
            let (control, rest) = label.split_at(label.find(" · ").unwrap_or(label.len()));
            queue_visible |= index == 0 && control.len() <= width;
            let style = Style::new().fg(theme.accent_soft);
            let mut highlight = style;
            let number = control.trim_start();
            let padding = control.len() - number.len();
            if let Some(hits) = labels.as_deref_mut().filter(|hits| {
                state.queue_label_ready()
                    && control.len() <= width
                    && (index == 0 || hits[0].is_some())
            }) {
                hits[index] = Some(Rect::new(
                    inner.x + padding as u16,
                    inner.y,
                    number.len() as u16,
                    1,
                ));
                highlight = style.add_modifier(Modifier::UNDERLINED);
            }
            let line = Line::from(vec![
                Span::styled(&control[..padding], style),
                Span::styled(number, highlight),
                Span::styled(rest, style),
                Span::styled(truncate_display(&preview, width), theme.muted_style()),
            ]);
            let row = Rect::new(inner.x, inner.y, inner.width, 1);
            frame.render_widget(Paragraph::new(line), row);
            // Busy, empty composers hide the cursor. Check the live queue
            // and input owner separately from that visual focus.
            if index == 0 && labels.is_some() && state.enter_front().is_some() {
                // A count by itself permits review only. To send, every
                // grapheme must be readable in its actual painted cell.
                let offset = Span::raw(label.as_str()).width();
                let pending_visible = state.steer_label().is_none()
                    || labels
                        .as_ref()
                        .is_some_and(|hits| hits[super::queue::STEER_LABEL].is_some());
                front_visible = pending_visible
                    && summary.as_ref() == draft
                    && offset + Span::raw(draft.as_str()).width() <= width
                    && painted_text(frame, row, row.x, &label)
                    && painted_text(frame, row, row.x + offset as u16, draft);
            }
            inner.height -= 1;
            inner.y += 1;
        }
    }
    let inline = state.inline_attachments(usize::from(inner.width));
    let mut painted_files = 0;
    if state.has_files() && !inline && inner.height > 1 {
        let files: Vec<_> = state.file_labels().collect();
        let width = usize::from(inner.width);
        let columns = file_columns(width).min(files.len()).max(1);
        let cell_width = width / columns;
        for (row, items) in files.chunks(columns).enumerate() {
            if inner.height <= 1 {
                break;
            }
            if let Some(images) = images.filter(|batch| batch.has_row(row, columns)) {
                for (index, image) in &images.ready {
                    if index / columns == row {
                        let cell = Rect::new(
                            inner.x + (index % columns * cell_width) as u16,
                            inner.y,
                            cell_width.saturating_sub(1) as u16,
                            PREVIEW_HEIGHT,
                        );
                        let bounds = media::render_thumbnail(frame, cell, image, theme);
                        if let Some(hits) = image_hits.as_deref_mut() {
                            hits.staged.push((*index, bounds));
                            if state.selectable_chat() {
                                let cells = session_images::painted_cells(frame, bounds, theme);
                                if let Some(hit) = super::thumbnail::session::Painted::new(
                                    state,
                                    super::media::Source::Staged(*index),
                                    image,
                                    cells,
                                ) {
                                    hits.hits.push(hit);
                                }
                            }
                        }
                    }
                }
                inner.height -= PREVIEW_HEIGHT;
                inner.y += PREVIEW_HEIGHT;
            }
            let mut line = String::new();
            let mut complete = focused && state.composer.is_empty();
            for (column, (_, name)) in items.iter().enumerate() {
                let index = row * columns + column + 1;
                let label = format!("{index} {name}");
                let item = truncate_display(&label, cell_width.saturating_sub(1));
                complete &= item == label;
                let padding = cell_width.saturating_sub(Span::raw(&item).width());
                line.push_str(&item);
                line.push_str(&" ".repeat(padding));
            }
            let area = Rect::new(inner.x, inner.y, inner.width, 1);
            frame.render_widget(
                Paragraph::new(Span::styled(
                    line.as_str(),
                    Style::new().fg(theme.accent_soft),
                )),
                area,
            );
            if complete && painted_text(frame, area, area.x, &line) {
                painted_files += items.len();
            }
            inner.height -= 1;
            inner.y += 1;
        }
    }
    if !state.composer.is_empty() || inline {
        let targets = composer::draw(frame, inner, state, theme, focused);
        if let Some(hits) = labels.filter(|_| focused && !inline && state.may_steer_by_enter()) {
            // Never steer a clipped line, a second line, or a projection
            // (such as a folded paste) that differs from the literal draft.
            let text = state.composer.text();
            if inner.height > 0
                && Span::raw(&text).width() < usize::from(inner.width)
                && painted_text(frame, inner, inner.x, &text)
            {
                hits[super::queue::BUSY_LABEL] = Some(inner);
            }
        }
        return targets;
    }
    let input_style = theme.muted_style().add_modifier(Modifier::ITALIC);
    let cue = if front_visible {
        "Enter steers queued line 1"
    } else {
        "Enter pauses and reviews queue"
    };
    let review = labels.filter(|_| {
        queue_visible
            && inner.height > 0
            && cue.len() <= usize::from(inner.width)
            && (front_visible || state.may_review_by_enter())
    });
    let placeholder = if let Some(hits) = review {
        let slot = if front_visible {
            super::queue::FRONT_LABEL
        } else {
            super::queue::ENTER_LABEL
        };
        hits[slot] = Some(Rect::new(inner.x, inner.y, cue.len() as u16, 1));
        cue.to_owned()
    } else if state.worker_parent.is_some() {
        "Use Ctrl+L to open the parent chat".to_owned()
    } else if state.user_shell == UserShell::Editing {
        "Type one command · Esc discards it".to_owned()
    } else if state.user_shell == UserShell::Running {
        "Waiting for shell output…".to_owned()
    } else if state.user_shell == UserShell::ChangingDirectory {
        "Waiting for directory access…".to_owned()
    } else if state.busy {
        if state.cancelling {
            "cancelling — waiting for the runner to stop…".to_owned()
        } else if state.pending_steer_id().is_some() {
            "Ctrl+S Review pending steer · Esc cancels the turn".to_owned()
        } else {
            if state.goal_active() {
                "Goal running · Esc pauses this turn".to_owned()
            } else {
                "running — Esc cancels the turn".to_owned()
            }
        }
    } else if state.has_files() {
        "Add a prompt or press Enter to send the staged files".to_owned()
    } else if let Some(hint) = state.steer_hint() {
        hint.to_owned()
    } else if compact {
        "Ask or type / for commands".to_owned()
    } else {
        "Ask opencode-rs to build, explain or plan…   / commands · @ files".to_owned()
    };
    frame.render_widget(
        Paragraph::new(Span::styled(placeholder, input_style)),
        inner,
    );
    if focused {
        frame.set_cursor_position(inner.as_position());
    }
    if painted_files > 0 && painted_files == state.pending_files.iter().len() {
        let tray = super::app::attachment_pointer::Attachments::file_tray(state, inner)?;
        return ComposerTargets::painted(state, inner, false, None, None, Some(tray));
    }
    None
}

// ---------------------------------------------------------------------------
// Footer
// ---------------------------------------------------------------------------

/// Only the idle shortcut row is optional. Never hide a decision, a
/// confirmation, an exit warning or the controls for a running turn.
fn show_footer(state: &AppState) -> bool {
    state.view.prompt_hints
        || state.goal_badge().is_some()
        || state.restored_review().is_some()
        || state.status_location().is_some()
        || state.leader_pending()
        || state.can_close_shell_review()
        || !state.overlay.is_none()
        || state.pending_permission.is_some()
        || state.pending_question.is_some()
        || state.pending_secret.is_some()
        || state.user_shell != UserShell::Off
        || state.worker_parent.is_some()
        || state.busy
        || state.quit_armed
        || state.has_fast_prefix()
}

fn render_footer(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &Theme,
    labels: &mut super::queue::Labels,
) -> (Option<Rect>, Option<Rect>) {
    let typed = labels[super::queue::BUSY_LABEL].take().is_some();
    if area.height == 0 || area.width == 0 {
        return (None, None);
    }
    frame.render_widget(Block::new().style(Style::new().bg(theme.surface)), area);
    if let Some(review) = state.restored_review() {
        let hint = match (area.width, review.uncertain) {
            (0..=15, _) => "Resize to send",
            (16..=45, _) if review.rewind => "Restored prompt",
            (_, _) if review.rewind => "Restored prompt · review before sending",
            (16..=45, true) => "Delivery unknown",
            (16..=45, false) => "Restored steer",
            (_, true) => "Delivery unknown · check chat before sending",
            (_, false) => "Restored steer · review before sending",
        };
        frame.render_widget(
            Paragraph::new(hint).style(Style::new().fg(theme.warning)),
            area,
        );
        return (None, None);
    }
    if let Some(folder) = state.status_location() {
        let width = usize::from(area.width);
        let prefix = if width >= 44 {
            " Working directory · "
        } else {
            " Cwd "
        };
        let suffix = if width >= 26 { "   Esc dismiss" } else { "" };
        let room = width.saturating_sub(Span::raw(prefix).width() + suffix.len());
        let value = file_paths::tail(folder, room).into_owned();
        let line = Line::from(vec![
            Span::styled(prefix, theme.muted_style()),
            Span::styled(value, Style::new().fg(theme.accent_soft)),
            Span::styled(suffix, theme.muted_style()),
        ]);
        frame.render_widget(Paragraph::new(line), area);
        return (None, None);
    }
    const CUE: &str = "Enter steers this turn";
    if typed && usize::from(area.width) >= CUE.len() {
        let wide = "Enter steers this turn   Ctrl+Q queue   Esc cancels the turn";
        let hint = if usize::from(area.width) >= wide.len() {
            wide
        } else {
            CUE
        };
        frame.render_widget(Span::styled(hint, Style::new().fg(theme.warning)), area);
        labels[super::queue::BUSY_LABEL] = Some(Rect::new(area.x, area.y, CUE.len() as u16, 1));
        return (None, None);
    }
    if let Some(hint) = state.busy_enter_help(usize::from(area.width)) {
        frame.render_widget(Span::styled(hint, Style::new().fg(theme.accent_soft)), area);
        return (None, None);
    }
    let (mut background, mut goal) = (None, None);
    let line = footer_with_hint(
        state,
        theme,
        &mut background,
        &mut goal,
        usize::from(area.width),
    );
    frame.render_widget(Paragraph::new(line), area);
    let painted = |(start, width): (usize, usize)| {
        (start + width <= usize::from(area.width))
            .then(|| Rect::new(area.x + start as u16, area.y, width as u16, 1))
    };
    (background.and_then(painted), goal.and_then(painted))
}

/// Concise key hints for the current state (modal hints replace the normal
/// keymap; a busy turn shows cancel/scroll hints instead of send).
pub fn footer_line(state: &AppState, theme: &Theme) -> Line<'static> {
    footer_with_hint(state, theme, &mut None, &mut None, usize::MAX)
}

fn footer_with_hint(
    state: &AppState,
    theme: &Theme,
    background: &mut Option<(usize, usize)>,
    goal: &mut Option<(usize, usize)>,
    width: usize,
) -> Line<'static> {
    if !show_footer(state) {
        return Line::default();
    }
    let mut spans: Vec<Span<'static>> = Vec::new();
    if state.leader_pending() {
        spans.push(Span::styled(
            format!(" {} ", state.leader_label()),
            theme.keycap(),
        ));
        add_key_hint(&mut spans, "?", "guide", theme);
        add_key_hint(&mut spans, "Esc", "cancel", theme);
        for (key, label) in state.leader_controls() {
            add_key_hint(&mut spans, &key, label, theme);
        }
        return Line::from(spans);
    }
    // Hints follow the same input owner as keyboard and pointer handling.
    if state.pending_secret.is_some() && state.focused_question().is_none() {
        add_key_hint(&mut spans, "Type", "secret (masked)", theme);
        add_key_hint(&mut spans, "Tab / ← →", "scope", theme);
        add_key_hint(&mut spans, "Enter", "save", theme);
        add_key_hint(&mut spans, "Esc", "skip", theme);
        add_key_hint(&mut spans, "Ctrl+C", "cancel", theme);
        return Line::from(spans);
    }
    if let Some(modal) = state.focused_question() {
        if state.reviewing_questions() {
            add_key_hint(&mut spans, "Tab / Shift+Tab", "revise", theme);
            add_key_hint(&mut spans, "PgUp / PgDn", "read", theme);
            add_key_hint(&mut spans, "Esc", "skip", theme);
            add_key_hint(&mut spans, "Ctrl+C", "cancel", theme);
            return Line::from(spans);
        }
        if state.question_tab().is_some() {
            add_key_hint(&mut spans, "Tab / Shift+Tab", "fields", theme);
        }
        let action = match state.question_tab() {
            Some(index) if index + 1 == modal.questions.len() => "review",
            Some(_) => "next",
            None => "submit",
        };
        if modal.editing_custom {
            add_key_hint(&mut spans, "Type", "answer", theme);
            add_key_hint(&mut spans, "Enter", action, theme);
            add_key_hint(&mut spans, "Esc", "back", theme);
            add_key_hint(&mut spans, "Ctrl+C", "cancel", theme);
        } else {
            let multiple = modal.question().is_some_and(|question| question.multiple);
            add_key_hint(&mut spans, "↑ ↓", "select", theme);
            add_key_hint(
                &mut spans,
                "Space",
                if multiple { "toggle" } else { "select" },
                theme,
            );
            add_key_hint(&mut spans, "Enter", action, theme);
            add_key_hint(&mut spans, "Esc", "skip", theme);
            add_key_hint(&mut spans, "Ctrl+C", "cancel", theme);
        }
        return Line::from(spans);
    }
    if let Some(modal) = &state.pending_permission {
        if state.previewing_rule() {
            add_key_hint(&mut spans, "Esc", "back to permission", theme);
            add_key_hint(&mut spans, "PgUp/Dn", "review rule", theme);
            return Line::from(spans);
        }
        if matches!(state.overlay, Overlay::Jobs(_)) {
            // The footer is drawn before the modal. Keep the approval hint
            // with the current frame's full target, never a prior viewport.
            add_key_hint(&mut spans, "Esc", "deny shell permission", theme);
            return Line::from(spans);
        }
        if matches!(&state.overlay,Overlay::Excerpt(review) if review.grant_visible.is_none()) {
            add_key_hint(&mut spans, "Esc", "deny · enlarge to review", theme);
            return Line::from(spans);
        }
        if requires_full_review(&modal.request) {
            // The footer is drawn before any permission viewport. The modal
            // itself advertises Y only after the entire action has appeared.
            add_key_hint(&mut spans, "PgDn", "review", theme);
            add_key_hint(&mut spans, "Esc", "deny", theme);
            return Line::from(spans);
        }
        if state.permission_selection.is_some() {
            // Only the freshly rendered request knows which actions a
            // narrow or resized frame can show. No stale approval hints.
            add_key_hint(&mut spans, "n", "deny", theme);
            return Line::from(spans);
        }
        add_key_hint(&mut spans, "y", "allow once", theme);
        if state.user_shell != UserShell::Running
            && !matches!(state.overlay, Overlay::Excerpt(_))
            && !requires_one_time_consent(modal.request.action, &modal.request.target)
        {
            add_key_hint(&mut spans, "a", "allow always", theme);
        }
        add_key_hint(&mut spans, "n / Esc", "deny", theme);
        return Line::from(spans);
    }
    if let Overlay::Workspaces(menu) = &state.overlay {
        if menu.can_clear_filter() && state.session_id == Some(menu.session) {
            add_key_hint(&mut spans, "Ctrl+U", "clear filter", theme);
            if menu.filter_rejected {
                let action = if menu.projects.is_some() {
                    "projects"
                } else {
                    "close"
                };
                add_key_hint(&mut spans, "Esc", action, theme);
                return Line::from(spans);
            }
        }
    }
    match &state.overlay {
        Overlay::Slash { .. } => {
            add_completion_hint(state, &mut spans, "↑ ↓", "select", theme);
            add_completion_hint(state, &mut spans, "Enter / Tab", "run", theme);
            add_completion_hint(state, &mut spans, "Esc", "close", theme);
            if state.view.mouse_capture && state.composer.plain_queue_input() {
                add_key_hint(&mut spans, "Click / wheel", "select", theme);
            }
        }
        Overlay::Files { .. } if state.file_menu.awaiting_scan() => {
            add_key_hint(&mut spans, "Esc", "close", theme);
        }
        Overlay::Files {
            query,
            selected,
            matches,
            token_start,
        } if state.context_folders() => {
            if let Some(row) = matches
                .get(*selected)
                .filter(|row| row.path.ends_with('/') && state.direct_command_id().is_some())
            {
                add_completion_hint(state, &mut spans, "↑ ↓", "select", theme);
                if row.path != *query {
                    add_completion_hint(state, &mut spans, "Tab", "browse folder", theme);
                }
                add_completion_hint(state, &mut spans, "Enter", "choose folder", theme);
                if state.view.mouse_capture && state.path_pointer_origin(*token_start) {
                    add_key_hint(&mut spans, "Click / wheel", "select", theme);
                }
            }
            add_completion_hint(state, &mut spans, "Esc", "close", theme);
        }
        Overlay::Files {
            query,
            selected,
            matches,
            token_start,
        } if state.file_menu.directory => {
            add_completion_hint(state, &mut spans, "↑ ↓", "select", theme);
            if query.is_empty() && state.file_menu.is_recent(*selected) {
                add_key_hint(&mut spans, "Ctrl+D", "forget recent", theme);
            }
            add_completion_hint(state, &mut spans, "Tab", "browse folder", theme);
            if state.file_menu.navigated || query.is_empty() {
                add_completion_hint(state, &mut spans, "Enter", "insert path", theme);
            } else {
                add_key_hint(&mut spans, "Enter", "use typed path", theme);
            }
            add_completion_hint(state, &mut spans, "Esc", "close", theme);
            if state.view.mouse_capture
                && !matches.is_empty()
                && state.path_pointer_origin(*token_start)
            {
                add_key_hint(&mut spans, "Click / wheel", "select", theme);
            }
        }
        Overlay::Files {
            query,
            selected,
            matches,
            token_start,
        } => {
            add_completion_hint(state, &mut spans, "↑ ↓", "select", theme);
            let row = matches.get(*selected);
            let worker = state.selected_worker().is_some();
            let folder = row.filter(|row| row.path.ends_with('/'));
            let ranged = super::file_search::mention_query(query).1
                && row.is_some_and(|file| file.path != *query);
            if worker {
                add_completion_hint(
                    state,
                    &mut spans,
                    "Enter / Tab",
                    "insert worker name",
                    theme,
                );
            } else if let Some(folder) = folder {
                if folder.path != *query {
                    add_completion_hint(state, &mut spans, "Tab", "browse folder", theme);
                }
                add_completion_hint(state, &mut spans, "Enter", "insert path", theme);
            } else {
                add_completion_hint(
                    state,
                    &mut spans,
                    "Enter / Tab",
                    if ranged {
                        "review lines"
                    } else {
                        "insert path"
                    },
                    theme,
                );
            }
            add_completion_hint(state, &mut spans, "Esc", "close", theme);
            if !ranged && folder.is_none() && !worker {
                add_key_hint(&mut spans, "#2-8 or :7", "choose lines", theme);
            }
            if state.view.mouse_capture
                && (!matches.is_empty() || worker)
                && state.path_pointer_origin(*token_start)
            {
                add_key_hint(&mut spans, "Click / wheel", "select", theme);
            }
        }
        Overlay::Fork(menu) => {
            if let Some(page) = &menu.undo {
                if menu.visible && page.complete() {
                    add_key_hint(&mut spans, "Ctrl+D", "move to draft", theme);
                } else {
                    add_key_hint(&mut spans, "PgUp/Dn", "read", theme);
                }
                add_key_hint(&mut spans, "Backspace", "back", theme);
            } else if menu.preview.is_some() {
                if menu.confirming_reuse() {
                    if menu.reuse_ready() {
                        add_key_hint(&mut spans, "Ctrl+D", "reuse", theme);
                    }
                } else {
                    add_key_hint(&mut spans, "Ctrl+Y", "fork", theme);
                    if menu.reuse_ready() {
                        add_key_hint(&mut spans, "R", "reuse here", theme);
                    }
                }
                add_key_hint(&mut spans, "PgUp/Dn", "read", theme);
                add_key_hint(&mut spans, "Backspace", "back", theme);
            } else {
                add_key_hint(&mut spans, "Enter", "preview", theme);
                add_key_hint(&mut spans, "Ctrl+U", "clear filter", theme);
            }
            add_key_hint(&mut spans, "Esc", "cancel", theme);
        }
        Overlay::Export(menu) => {
            use super::export::Phase;
            match menu.phase {
                Phase::Options => {
                    add_key_hint(&mut spans, "Tab", "format", theme);
                    add_key_hint(&mut spans, "Ctrl+U", "new name", theme);
                    add_key_hint(&mut spans, "Enter", "review", theme);
                }
                Phase::Review(_) => add_key_hint(&mut spans, "Ctrl+Y", "save", theme),
                Phase::Saved => {}
            }
            add_key_hint(&mut spans, "Esc", "close", theme);
        }
        Overlay::Excerpt(review) if review.find.is_some() => {
            add_key_hint(&mut spans, "Enter / ↓", "next", theme);
            add_key_hint(&mut spans, "↑", "previous", theme);
            add_key_hint(&mut spans, "Esc", "restore page", theme);
            add_key_hint(&mut spans, "Ctrl+F", "keep page", theme);
            add_key_hint(&mut spans, "Ctrl+U", "clear", theme);
        }
        Overlay::Excerpt(review) => {
            use super::excerpt::Phase;
            match review.phase {
                Phase::Confirm => add_key_hint(&mut spans, "Enter", "read for preview", theme),
                Phase::Choosing(ref menu) => {
                    add_key_hint(&mut spans, "↑↓", "choose", theme);
                    let tab = if menu.parent().is_some() {
                        "listing"
                    } else {
                        "complete"
                    };
                    add_key_hint(&mut spans, "Tab", tab, theme);
                    add_key_hint(&mut spans, "Enter", "review", theme);
                }
                Phase::Catalog(_) => add_key_hint(&mut spans, "PgUp/Dn", "read", theme),
                Phase::Preview(_) | Phase::Reference(_) => {
                    if review.can_browse() {
                        add_key_hint(&mut spans, "Tab", "choose entry", theme);
                    }
                    add_key_hint(&mut spans, "Ctrl+F", "find", theme);
                    add_key_hint(&mut spans, "Ctrl+Y", "insert text", theme);
                    add_key_hint(&mut spans, "PgUp/Dn", "read", theme);
                }
                _ => {}
            }
            add_key_hint(&mut spans, "Esc", "keep draft", theme);
        }
        Overlay::Model { .. } if state.model_menu.gateway.is_some() => {
            add_key_hint(&mut spans, "Esc", "back", theme);
            add_key_hint(&mut spans, "Ctrl+C", "return to models", theme);
        }
        Overlay::Model { .. } if state.model_menu.effort.is_some() => {
            add_key_hint(&mut spans, "↑ ↓", "effort", theme);
            add_key_hint(&mut spans, "Enter", "apply", theme);
            add_key_hint(&mut spans, "Esc", "back", theme);
        }
        Overlay::Model { .. } => {
            add_key_hint(&mut spans, "↑ ↓", "choose", theme);
            if let Some(row) = state.selected_model() {
                if let Some(key) = state.keymap.model_favorite_hint() {
                    let action = if state.favorites.position(row).is_some() {
                        "unfavorite"
                    } else {
                        "favorite"
                    };
                    add_key_hint(&mut spans, &key, action, theme);
                }
                if !row.reasoning_efforts().is_empty() {
                    add_key_hint(&mut spans, "→", "effort", theme);
                }
                if let Some(key) = state.keymap.modal_hint(super::keymap::Action::ModelConnect) {
                    add_key_hint(&mut spans, &key, "connect", theme);
                }
                if state.model_menu.requested_effort().is_none()
                    && !state.model_menu.pointer.reviewing()
                {
                    add_picker_submit(&mut spans, state, "switch", theme);
                }
            } else if state.selected_group().is_some() {
                add_picker_submit(&mut spans, state, "expand", theme);
            }
            add_key_hint(&mut spans, "F5", "refresh", theme);
            add_key_hint(&mut spans, "Esc", "cancel", theme);
        }
        Overlay::Sessions {
            sessions, action, ..
        } => match action {
            SessionAction::Rename { .. } => {
                add_key_hint(&mut spans, "Enter", "save", theme);
                add_key_hint(&mut spans, "Esc", "cancel", theme);
                add_key_hint(&mut spans, "← → Home End", "move cursor", theme);
                add_key_hint(&mut spans, "Backspace", "delete char", theme);
            }
            SessionAction::ConfirmDelete { .. } => {
                add_key_hint(&mut spans, "y / Enter", "confirm", theme);
                add_key_hint(&mut spans, "Esc", "cancel", theme);
            }
            SessionAction::Browse if state.saved_search.is_some() => {
                add_key_hint(&mut spans, "Ctrl+U", "clear", theme);
                add_key_hint(&mut spans, "Esc", "back", theme);
            }
            SessionAction::Browse if state.session_filter_rejected() => {
                add_key_hint(&mut spans, "Ctrl+U", "clear filter", theme);
                add_key_hint(&mut spans, "Backspace", "edit filter", theme);
                add_key_hint(&mut spans, "Esc", "close", theme);
            }
            SessionAction::Browse if sessions.is_empty() => {
                if state.can_change_session_scope() {
                    add_key_hint(&mut spans, "Ctrl+A", "all projects", theme);
                }
                add_key_hint(&mut spans, "Ctrl+N", "new session", theme);
                add_key_hint(&mut spans, "Esc", "close", theme);
            }
            SessionAction::Browse => {
                add_picker_submit(&mut spans, state, "open", theme);
                let primary = state
                    .selected_session_record()
                    .filter(|row| row.parent_id.is_none());
                if let Some(row) = primary.filter(|row| {
                    !state.session_is_archived(row.id)
                        && state.worker_parent.is_none()
                        && state.tab_idle()
                }) {
                    if let Some(key) = state.keymap.session_pin_hint() {
                        let pin = if state.session_pinned(row) {
                            "unpin"
                        } else {
                            "pin"
                        };
                        add_key_hint(&mut spans, &key, pin, theme);
                    }
                }
                if state.can_change_session_scope() && state.mini_replay != Some(0) {
                    add_key_hint(&mut spans, "Ctrl+G", "messages", theme);
                }
                if state.can_change_session_scope() {
                    add_key_hint(&mut spans, "Ctrl+A", "all projects", theme);
                }
                add_key_hint(&mut spans, "F2", "rename", theme);
                if let Some(row) = primary {
                    let action = if state.session_is_archived(row.id) {
                        "restore"
                    } else {
                        "archive"
                    };
                    add_key_hint(&mut spans, "F3", action, theme);
                }
                add_key_hint(&mut spans, "Del", "delete", theme);
                add_key_hint(&mut spans, "F5", "refresh", theme);
                add_key_hint(&mut spans, "Esc", "close", theme);
                add_key_hint(&mut spans, "type", "filter", theme);
                add_key_hint(&mut spans, "↑↓", "move", theme);
            }
        },
        Overlay::Agent { .. } => {
            add_key_hint(&mut spans, "↑ ↓", "choose agent", theme);
            add_picker_submit(&mut spans, state, "switch", theme);
            add_key_hint(&mut spans, "Esc", "cancel", theme);
            add_key_hint(&mut spans, "type", "filter", theme);
            add_key_hint(&mut spans, "Ctrl+U", "clear", theme);
            add_key_hint(&mut spans, "PgUp/PgDn", "page", theme);
            add_key_hint(&mut spans, "Home/End", "first/last", theme);
        }
        Overlay::SavedDrafts(panel) => {
            if panel.visible {
                use crate::tui::state::stash::saved::Mode;
                match panel.mode {
                    Mode::List => {
                        add_key_hint(&mut spans, "Tab", "memory", theme);
                        add_key_hint(&mut spans, "F5", "refresh", theme);
                        if panel.filter.active() {
                            add_key_hint(&mut spans, "Esc", "clear search", theme);
                        } else {
                            add_key_hint(&mut spans, "/ or Ctrl+F", "find", theme);
                        }
                        if panel.armed(state.transcript_epoch) {
                            let hint = if panel.marked() {
                                "review references"
                            } else {
                                "copy to prompt"
                            };
                            add_key_hint(&mut spans, "Enter", hint, theme);
                            add_key_hint(&mut spans, "Right", "read", theme);
                            add_key_hint(&mut spans, "Del / Ctrl+D", "review removal", theme);
                            if panel.rows.len() > 1 {
                                add_key_hint(&mut spans, "PgUp/Dn", "page", theme);
                                add_key_hint(&mut spans, "Home/End", "first/last", theme);
                            }
                        }
                    }
                    Mode::Save | Mode::Read | Mode::MemoryRead => {
                        if panel.armed(state.transcript_epoch) {
                            add_key_hint(&mut spans, "Y", "save local copy", theme);
                        }
                        if panel.paged() {
                            add_key_hint(&mut spans, "PgUp/PgDn", "read", theme);
                        }
                    }
                    Mode::Restore => add_key_hint(&mut spans, "Y", "copy to prompt", theme),
                    Mode::Delete => add_key_hint(&mut spans, "Y", "delete saved copy", theme),
                }
            }
            if !state.draft_filter_active() {
                add_key_hint(&mut spans, "Esc", "back", theme);
            }
        }
        Overlay::Stash { selected, deleting } => {
            let remove = state
                .keymap
                .modal_hint(super::keymap::Action::StashDelete)
                .map_or_else(|| "Del".to_owned(), |key| format!("Del / {key}"));
            if *deleting {
                add_key_hint(&mut spans, &remove, "confirm removal", theme);
            } else {
                let search = state.memory_filter().active();
                let has_row =
                    state.stash_len() != 0 && (!search || !state.memory_filter().rows().is_empty());
                let memory_only = has_row && state.memory_only_draft(*selected);
                if memory_only {
                    spans.push(Span::styled("Memory only", theme.muted_style()));
                }
                add_key_hint(&mut spans, "Tab", "saved drafts", theme);
                if !search {
                    add_key_hint(&mut spans, "/ or Ctrl+F", "find", theme);
                }
                if has_row {
                    if state.memory_readable(*selected) {
                        add_key_hint(&mut spans, "Right", "read", theme);
                    }
                    if !memory_only {
                        add_key_hint(
                            &mut spans,
                            if search { "Ctrl+S" } else { "S" },
                            "review save",
                            theme,
                        );
                    }
                    add_key_hint(&mut spans, "Enter", "restore", theme);
                    add_key_hint(&mut spans, "↑↓", "choose", theme);
                    add_key_hint(&mut spans, &remove, "remove", theme);
                    if state.stash_len() > 1 {
                        add_key_hint(&mut spans, "PgUp/Dn", "page", theme);
                        add_key_hint(&mut spans, "Home/End", "first/last", theme);
                    }
                }
            }
            add_key_hint(
                &mut spans,
                "Esc",
                if state.draft_filter_active() {
                    "clear search"
                } else {
                    "close"
                },
                theme,
            );
        }
        Overlay::ConfirmExit => {
            // The affirmative key is shown only beside the complete warning.
            add_key_hint(&mut spans, "n / Esc", "cancel", theme);
        }
        Overlay::Variants { .. } => {
            add_key_hint(&mut spans, "↑↓", "choose effort", theme);
            add_key_hint(&mut spans, "Enter", "apply", theme);
            add_key_hint(&mut spans, "Esc", "close", theme);
        }
        Overlay::Palette(menu) if menu.review.is_some() => {
            add_key_hint(&mut spans, "Esc", "cancel", theme);
        }
        Overlay::Palette(menu) => {
            let action = if menu
                .rows
                .get(menu.selected)
                .is_some_and(|row| row.prepare())
            {
                "prepare"
            } else {
                "select"
            };
            add_key_hint(&mut spans, "↑↓", "choose", theme);
            add_key_hint(&mut spans, "Enter", action, theme);
            add_key_hint(&mut spans, "Esc", "close", theme);
            add_key_hint(&mut spans, "Ctrl+U", "clear filter", theme);
            add_key_hint(&mut spans, "PgUp/Dn", "page", theme);
        }
        Overlay::Debug(_)
        | Overlay::Todos(_)
        | Overlay::Handoffs(_)
        | Overlay::Approvals(_)
        | Overlay::Update(_)
        | Overlay::Aside(_)
        | Overlay::Goal(_)
        | Overlay::ChatCopy(_)
        | Overlay::DirectoryCopy(_)
        | Overlay::AttachmentReview(_)
        | Overlay::TurnRedo(_)
        | Overlay::PendingSteers(_)
        | Overlay::Credentials(_) => {}
        Overlay::Lineage(_) => {
            add_key_hint(&mut spans, "↑↓", "select", theme);
            add_key_hint(&mut spans, "Enter", "open chat", theme);
            add_key_hint(&mut spans, "Esc", "back", theme);
        }
        Overlay::Overview(_) | Overlay::Highlights(_) => {
            add_key_hint(&mut spans, "↑↓", "scroll", theme);
            add_key_hint(&mut spans, "Esc", "close", theme);
        }
        Overlay::ToolOutput(_) | Overlay::UsageHistory(_) => {
            add_key_hint(&mut spans, "↑↓", "step", theme);
            add_key_hint(&mut spans, "Enter", "jump", theme);
            add_key_hint(&mut spans, "Esc", "close", theme);
        }
        Overlay::Stats(_) => {
            add_key_hint(&mut spans, "← →", "range", theme);
            add_key_hint(&mut spans, "↑↓", "scroll", theme);
            add_key_hint(&mut spans, "Esc", "close", theme);
        }
        Overlay::Diagnostics(menu) => {
            if menu.expanded {
                add_key_hint(&mut spans, "↑↓", "scroll", theme);
                add_key_hint(&mut spans, "Esc", "back", theme);
            } else {
                add_key_hint(&mut spans, "↑↓", "select", theme);
                add_key_hint(&mut spans, "Tab", "severity", theme);
                add_key_hint(&mut spans, "Enter", "details", theme);
                add_key_hint(&mut spans, "Esc", "close", theme);
            }
            add_key_hint(&mut spans, "PgUp/Dn", "page", theme);
        }
        Overlay::Diff(_) => add_key_hint(&mut spans, "Esc", "close review", theme),
        Overlay::Workers(menu) => {
            let keys = super::keymap::Activity::Workers.hints(&state.keymap);
            if menu.filtering() {
                if !menu.invalid_filter() {
                    add_key_hint(&mut spans, "Enter", "apply filter", theme);
                }
                add_key_hint(&mut spans, "Ctrl+U", "reset", theme);
            } else if menu.confirm.is_some() {
                add_key_hint(&mut spans, "Ctrl+Y", "request stop", theme);
            } else if menu
                .details
                .as_ref()
                .is_some_and(|details| details.history.is_some())
            {
                add_key_hint(&mut spans, "↑↓", "scroll", theme);
                add_key_hint(&mut spans, "F5", "refresh", theme);
            } else if menu.details.is_some() {
                add_key_hint(&mut spans, "↑↓", "parents", theme);
                add_key_hint(&mut spans, "F5", "refresh", theme);
                if menu.row().is_some_and(|row| row.cancel) {
                    if let Some(key) = &keys.stop {
                        add_key_hint(&mut spans, key, "review stop", theme);
                    }
                }
            } else {
                add_key_hint(&mut spans, &keys.movement, "select", theme);
                if menu.row().is_some() {
                    add_key_hint(&mut spans, "Tab", "details", theme);
                }
                if let Some((folded, _)) = menu.row().and_then(|row| menu.branch(row.id)) {
                    add_key_hint(
                        &mut spans,
                        "Space",
                        if folded { "expand" } else { "fold" },
                        theme,
                    );
                }
                if state.activity_switch_available() {
                    add_key_hint(&mut spans, "← →", "jobs", theme);
                }
                add_key_hint(&mut spans, "/", "filter", theme);
                add_key_hint(&mut spans, "Ctrl+A", "status", theme);
                add_key_hint(&mut spans, "F5", "refresh", theme);
                if menu.row().is_some_and(|row| row.cancel) {
                    if let Some(key) = &keys.stop {
                        add_key_hint(&mut spans, key, "review stop", theme);
                    }
                }
            }
            let clear =
                menu.filter_text().is_some() && menu.details.is_none() && menu.confirm.is_none();
            add_key_hint(
                &mut spans,
                "Esc",
                if clear { "clear filter" } else { "back" },
                theme,
            );
        }
        Overlay::Jobs(menu) => {
            let keys = super::keymap::Activity::Jobs.hints(&state.keymap);
            if menu.confirm.is_some() {
                add_key_hint(&mut spans, "Ctrl+Y", "stop shell", theme);
                add_key_hint(&mut spans, "Esc", "back", theme);
            } else {
                if menu.pending.is_none() {
                    add_key_hint(
                        &mut spans,
                        if menu.output.is_some() {
                            "↑↓"
                        } else {
                            &keys.movement
                        },
                        if menu.output.is_some() {
                            "scroll"
                        } else {
                            "select"
                        },
                        theme,
                    );
                    if menu.output.is_none() {
                        if state.activity_switch_available() {
                            add_key_hint(&mut spans, "← →", "workers", theme);
                        }
                        if let Some(key) = &keys.select {
                            add_key_hint(&mut spans, key, "output", theme);
                        }
                    } else if menu.reviewed.is_some() {
                        add_key_hint(&mut spans, "o", "copy page", theme);
                    }
                    add_key_hint(&mut spans, "F5", "refresh", theme);
                    if menu.row().is_some_and(|row| row.can_stop()) {
                        if let Some(key) = &keys.stop {
                            add_key_hint(&mut spans, key, "review stop", theme);
                        }
                    }
                }
                add_key_hint(&mut spans, "Esc", "back", theme);
            }
        }
        Overlay::Media(menu) => {
            if menu.panel.is_some() {
                add_key_hint(&mut spans, "Esc", "back", theme);
                add_key_hint(&mut spans, "I", "details", theme);
                add_key_hint(&mut spans, "?", "controls", theme);
            } else if menu.removing() {
                add_key_hint(&mut spans, "Del", "confirm removal", theme);
                add_key_hint(&mut spans, "Esc", "keep", theme);
            } else {
                add_key_hint(&mut spans, "← →", "previous / next", theme);
                add_key_hint(&mut spans, "I", "details", theme);
                add_key_hint(&mut spans, "?", "controls", theme);
                if menu
                    .item()
                    .is_some_and(|item| matches!(item.source, super::media::Source::Staged(_)))
                {
                    add_key_hint(&mut spans, "Del", "remove", theme);
                }
                add_key_hint(&mut spans, "Esc", "close", theme);
            }
        }
        Overlay::Queue(menu) => {
            let remove = state.key_hint("queued_prompt.delete", "Ctrl+D");
            let remove = if remove.is_empty() {
                "Del".to_owned()
            } else {
                format!("Del / {remove}")
            };
            if menu.filter_rejected {
                add_key_hint(&mut spans, "Backspace", "previous filter", theme);
                add_key_hint(&mut spans, "Esc", "close", theme);
            } else if menu.read_only() {
                add_key_hint(&mut spans, "↑↓", "choose", theme);
                add_key_hint(&mut spans, "PgUp/Dn", "read", theme);
                add_key_hint(&mut spans, "Esc", "close", theme);
            } else if menu.deleting {
                add_key_hint(&mut spans, &remove, "confirm removal", theme);
                add_key_hint(&mut spans, "Esc", "keep", theme);
            } else {
                if state.composer.is_empty() {
                    let undo = state.key_hint("queued_prompt.undo", "Ctrl+U");
                    let restore = if undo.is_empty() {
                        "Enter".to_owned()
                    } else {
                        format!("Enter / {undo}")
                    };
                    add_key_hint(&mut spans, &restore, "restore", theme);
                }
                add_key_hint(&mut spans, "Shift+↑↓", "move", theme);
                if state.queue_source().is_some() {
                    add_key_hint(&mut spans, "Ctrl+S", "review steer", theme);
                }
                add_key_hint(&mut spans, &remove, "remove", theme);
                add_key_hint(&mut spans, "PgUp/Dn", "read", theme);
                add_key_hint(&mut spans, "Esc", "close", theme);
            }
        }
        Overlay::Tabs {
            filter_rejected: true,
            ..
        } => {
            add_key_hint(&mut spans, "Ctrl+U", "clear filter", theme);
            add_key_hint(&mut spans, "Backspace", "edit", theme);
            add_key_hint(&mut spans, "Esc", "back", theme);
        }
        Overlay::Tabs { closed, query, .. } => {
            if state
                .tabs
                .rename
                .as_ref()
                .and_then(|edit| edit.suggestion.as_ref())
                .is_some_and(|title| title.running())
            {
                add_key_hint(&mut spans, "Esc", "stop suggesting", theme);
            } else if let Some(edit) = &state.tabs.rename {
                if !edit.review_clipped(width.saturating_sub(4)) {
                    add_key_hint(&mut spans, "Enter", "save name", theme);
                }
                add_key_hint(&mut spans, "Ctrl+U", "clear", theme);
                add_key_hint(&mut spans, "Esc", "cancel", theme);
            } else if *closed {
                add_picker_submit(&mut spans, state, "reopen", theme);
                add_key_hint(&mut spans, "Ctrl+L", "open tabs", theme);
            } else {
                add_picker_submit(&mut spans, state, "switch", theme);
                if state.tabs.action_frame.is_some() {
                    add_key_hint(&mut spans, "F2", "rename", theme);
                    add_key_hint(&mut spans, "Ctrl+Y", "copy ID", theme);
                }
                if state.tab_mention.is_some() {
                    add_key_hint(&mut spans, "Tab", "mention", theme);
                }
                add_key_hint(&mut spans, "Shift+←/→", "move", theme);
                add_key_hint(&mut spans, "Del", "close tab", theme);
                add_key_hint(&mut spans, "Ctrl+L", "closed tabs", theme);
            }
            if state.tabs.rename.is_none() {
                if !query.is_empty() {
                    add_key_hint(&mut spans, "Ctrl+U", "clear filter", theme);
                }
                add_key_hint(&mut spans, "F5", "refresh", theme);
                add_key_hint(&mut spans, "Esc", "back", theme);
            }
        }
        Overlay::Fast(_) => {
            add_key_hint(&mut spans, "Esc", "keep draft", theme);
        }
        Overlay::Mcp(menu) if menu.filter_rejected => {
            add_key_hint(&mut spans, "Ctrl+U", "clear filter", theme);
            add_key_hint(&mut spans, "Esc", "close", theme);
        }
        Overlay::Mcp(menu) if menu.status_only() => {
            add_key_hint(&mut spans, "↑↓", "browse", theme);
            add_key_hint(&mut spans, "Esc", "close", theme);
        }
        Overlay::Mcp(menu) if menu.diagnosis.is_some() => {
            if menu
                .diagnosis
                .as_ref()
                .is_some_and(crate::tui::mcp::Diagnosis::ready)
            {
                add_key_hint(&mut spans, "C", "copy summary", theme);
                if state.empty_help_draft() {
                    add_key_hint(&mut spans, "I", "prepare draft", theme);
                }
            }
            add_key_hint(&mut spans, "PgUp/Dn", "pages", theme);
            add_key_hint(&mut spans, "Esc", "back", theme);
        }
        Overlay::Mcp(menu) if menu.working => {}
        Overlay::Mcp(menu) if menu.ticket.is_some() => {
            if menu.visible {
                add_key_hint(&mut spans, "Ctrl+Y", "confirm", theme);
            }
            add_key_hint(&mut spans, "Esc", "cancel", theme);
        }
        Overlay::McpPrompt(menu) => {
            if matches!(&menu.content, super::mcp_prompt::Content::Browse(list) if list.filter_rejected)
            {
                add_key_hint(&mut spans, "Ctrl+U", "clear filter", theme);
            } else if !menu.paste_blocked {
                add_key_hint(&mut spans, "↑↓", "navigate", theme);
            }
            add_key_hint(&mut spans, "Esc", "cancel", theme);
        }
        Overlay::Mcp(menu) => {
            if menu.can_diagnose() {
                add_key_hint(&mut spans, "Ctrl+D", "troubleshoot", theme);
            }
            if menu.selection().is_some_and(|row| !row.ambiguous) {
                let shortcut = menu
                    .painted
                    .and_then(|_| state.keymap.mcp_toggle_hint(!menu.query.is_empty()));
                let keys =
                    shortcut.map_or_else(|| "Enter".to_owned(), |key| format!("{key} / Enter"));
                add_key_hint(&mut spans, &keys, "review", theme);
            }
            if menu
                .selection()
                .is_some_and(|row| row.connected && !row.ambiguous)
            {
                add_key_hint(&mut spans, "Tab", "prompts", theme);
            }
            add_key_hint(&mut spans, "↑↓", "choose", theme);
            add_key_hint(&mut spans, "F5", "refresh", theme);
            add_key_hint(&mut spans, "Esc", "close", theme);
        }
        Overlay::Workspaces(menu) if menu.checkout.is_some() => {
            if let Some(form) = &menu.checkout {
                if form.removal.is_some() {
                    if form.visible {
                        add_key_hint(&mut spans, "Ctrl+D", "confirm removal", theme);
                    }
                } else if form.visible {
                    add_key_hint(&mut spans, "Enter", "create and open", theme);
                } else if form.stage.as_ref().is_some_and(|stage| !stage.editing) {
                    add_key_hint(&mut spans, "Enter", "stage", theme);
                } else if form.review.is_none() {
                    add_key_hint(&mut spans, "Enter", "review", theme);
                }
                let edit = form.stage.is_some() && form.review.is_some();
                add_key_hint(
                    &mut spans,
                    "Esc",
                    if edit { "edit draft" } else { "cancel" },
                    theme,
                );
            }
        }
        Overlay::Workspaces(menu) if menu.review.is_some() => {
            if menu.review.as_ref().is_some_and(|review| review.visible) {
                add_key_hint(&mut spans, "Y", "move chat", theme);
            }
            add_key_hint(&mut spans, "N / Esc", "cancel", theme);
        }
        Overlay::Workspaces(menu) if menu.list == super::workspace::WorkspaceList::Move => {
            if menu.visible_folder.is_some() {
                add_key_hint(&mut spans, "Enter", "review move", theme);
            }
            add_key_hint(&mut spans, "↑↓", "choose", theme);
            add_key_hint(&mut spans, "F5", "refresh", theme);
            add_key_hint(&mut spans, "Esc", "close", theme);
        }
        Overlay::Workspaces(menu) if menu.list.is_chats() => {
            if state.can_change_session_scope() {
                add_key_hint(&mut spans, "Ctrl+A", "this project", theme);
                if !menu.loading() && menu.older_available() {
                    let label = if menu.older.as_ref().is_some_and(|page| page.searched) {
                        "more older chats"
                    } else {
                        "search older"
                    };
                    add_key_hint(&mut spans, "Ctrl+G", label, theme);
                }
            }
            if menu.visible_chat.is_some() {
                add_picker_submit(&mut spans, state, "open chat", theme);
            }
            add_key_hint(&mut spans, "↑↓", "choose", theme);
            add_key_hint(&mut spans, "Tab", "projects", theme);
            add_key_hint(&mut spans, "F5", "refresh", theme);
            add_key_hint(&mut spans, "Esc", "close", theme);
        }
        Overlay::Workspaces(menu) if menu.loading() => {
            add_key_hint(&mut spans, "Esc", "cancel", theme);
        }
        Overlay::Workspaces(menu) if menu.projects.is_some() => {
            add_key_hint(&mut spans, "← / Esc", "projects", theme);
            if menu.visible_folder.is_some() {
                add_picker_submit(&mut spans, state, "open", theme);
            }
            add_key_hint(&mut spans, "↑↓", "choose", theme);
            add_key_hint(&mut spans, "F5", "refresh", theme);
            add_key_hint(&mut spans, "Tab", "current project", theme);
        }
        Overlay::Workspaces(menu) => {
            use super::keymap::Action;
            let hint = |action, fallback: &str| {
                if menu.current_worktrees() {
                    state.keymap.modal_hint(action)
                } else {
                    Some(fallback.to_string())
                }
            };
            if menu.project().is_some() {
                add_key_hint(&mut spans, "→", "project worktrees", theme);
            }
            if menu.visible_folder.is_some() {
                add_picker_submit(&mut spans, state, "open", theme);
            }
            if menu.current_worktrees() && state.can_create_checkout() {
                if let Some(key) = hint(Action::WorktreeNew, "Ctrl+A") {
                    add_key_hint(&mut spans, &key, "stage", theme);
                }
                add_key_hint(&mut spans, "Ctrl+N", "new worktree", theme);
                if menu.visible_folder.as_ref().is_some_and(|row| !row.current) {
                    if let Some(key) = hint(Action::WorktreeDelete, "Ctrl+D") {
                        add_key_hint(&mut spans, &key, "review removal", theme);
                    }
                }
            }
            if menu.list == super::workspace::WorkspaceList::Projects {
                add_key_hint(&mut spans, "Ctrl+F", "chats", theme);
            }
            add_key_hint(&mut spans, "↑↓", "choose", theme);
            let list = if matches!(menu.list, super::workspace::WorkspaceList::Worktrees) {
                "projects"
            } else {
                "worktrees"
            };
            add_key_hint(&mut spans, "Tab", list, theme);
            if menu.visible_folder.as_ref().is_some_and(|row| !row.current)
                && !matches!(menu.list, super::workspace::WorkspaceList::Folder(_))
            {
                if let Some(key) = hint(Action::WorktreeMove, "Ctrl+M") {
                    add_key_hint(&mut spans, &key, "move chat", theme);
                }
            }
            if let Some(key) = hint(Action::WorktreeRefresh, "F5") {
                add_key_hint(&mut spans, &key, "refresh", theme);
            }
            add_key_hint(&mut spans, "Esc", "close", theme);
        }
        Overlay::Navigation {
            filter_rejected: true,
            ..
        } => {
            add_key_hint(&mut spans, "Ctrl+U", "clear filter", theme);
            add_key_hint(&mut spans, "Esc", "close", theme);
        }
        Overlay::Navigation { .. } if super::find::active(state) => {
            // A clipped modifier can describe a different key. Admit
            // whole controls only, including the current route to jump.
            let mut hint = |key: &str, label: &str| {
                if !key.is_empty() {
                    let before = spans.len();
                    add_key_hint(&mut spans, key, label, theme);
                    if spans.iter().map(Span::width).sum::<usize>() > width {
                        spans.truncate(before);
                    }
                }
            };
            let arrows = if state.ascii_mini() { "^v" } else { "↑↓" };
            if let Some((next, previous)) = state.keymap.find_shortcuts() {
                if state.keymap.find_enter_cycles() {
                    hint("Enter", "next");
                    hint("Tab", "jump");
                } else {
                    hint("Enter", "jump");
                }
                hint("Esc", "cancel");
                hint(&next, "next");
                hint(&previous, "previous");
                hint("Shift+Enter", "previous");
                hint(arrows, "match");
                hint("PgUp/Dn", "page");
                hint("Home/End", "first/last");
            } else {
                hint(arrows, "match");
                hint("Enter", "jump");
                hint("Esc", "cancel");
                hint("PgUp/Dn", "page");
                hint("Home/End", "first/last");
                hint("F3 / Shift+F3", "next / previous");
                hint("Shift+Enter", "previous");
            }
        }
        Overlay::Navigation { .. } | Overlay::Skills { .. } => {
            let action = if matches!(state.overlay, Overlay::Skills { .. }) {
                "insert"
            } else {
                "jump"
            };
            add_key_hint(&mut spans, "Enter", action, theme);
            if state.timeline_can_preview() {
                add_key_hint(&mut spans, "Tab", "preview", theme);
            }
            add_key_hint(&mut spans, "↑↓", "choose", theme);
            add_key_hint(&mut spans, "type", "filter", theme);
            add_key_hint(&mut spans, "Esc", "close", theme);
            if matches!(state.overlay, Overlay::Skills { .. }) && state.view.mouse_capture {
                add_key_hint(&mut spans, "Click / wheel", "highlight", theme);
            }
            if matches!(&state.overlay, Overlay::Skills { matches, .. }|Overlay::Navigation { matches, .. } if matches.len() > 1)
            {
                add_key_hint(&mut spans, "PgUp/Dn", "page", theme);
                add_key_hint(&mut spans, "Home/End", "first/last", theme);
            }
        }
        Overlay::Transcript { .. } => {
            add_key_hint(&mut spans, "/", "search", theme);
            add_key_hint(&mut spans, "Ctrl+K", "shortcuts", theme);
            add_key_hint(&mut spans, "←→", "change", theme);
            add_key_hint(&mut spans, "Ctrl+R", "reset one", theme);
            add_key_hint(&mut spans, "R", "reset all", theme);
            add_key_hint(&mut spans, "Esc", "done", theme);
            add_key_hint(&mut spans, "↑↓", "choose", theme);
            add_key_hint(&mut spans, "PgUp/Dn", "page", theme);
        }
        Overlay::Settings(menu) if menu.themes.is_some() => {
            add_key_hint(&mut spans, "↑↓", "preview", theme);
            add_key_hint(&mut spans, "Enter", "save", theme);
            add_key_hint(&mut spans, "Ctrl+U", "clear", theme);
            add_key_hint(&mut spans, "Esc", "cancel", theme);
        }
        Overlay::Settings(menu) if menu.shortcuts.is_some() => {
            add_key_hint(&mut spans, "Esc", "back", theme);
            add_key_hint(&mut spans, "Ctrl+C", "close shortcuts", theme);
        }
        Overlay::Settings(menu) => {
            if menu.review.is_some() {
                add_key_hint(&mut spans, "Esc", "cancel", theme);
            } else {
                add_key_hint(&mut spans, "Enter", "select", theme);
                add_key_hint(&mut spans, "←→", "change", theme);
                add_key_hint(&mut spans, "Ctrl+R", "reset one", theme);
                add_key_hint(&mut spans, "Ctrl+U", "clear", theme);
                add_key_hint(&mut spans, "Esc", "back", theme);
            }
            add_key_hint(&mut spans, "F3", "close settings", theme);
        }
        Overlay::Help => {
            add_key_hint(&mut spans, "PgUp / PgDn", "scroll", theme);
            if state.help_filter.is_some() {
                add_key_hint(&mut spans, "Ctrl+U", "clear search", theme);
                add_key_hint(&mut spans, "Esc", "back", theme);
            } else {
                add_key_hint(&mut spans, "/ or Ctrl+F", "find", theme);
                if state.help_scroll.browser.is_some() {
                    add_key_hint(&mut spans, "← →", "group", theme);
                    add_key_hint(&mut spans, "Space", "layout", theme);
                    add_key_hint(&mut spans, "Tab", "help", theme);
                } else {
                    add_key_hint(&mut spans, "Tab", "browse keys", theme);
                    if !state.help_scroll.leader {
                        add_key_hint(&mut spans, "O", "open README online", theme);
                    }
                }
                add_key_hint(&mut spans, "Esc", "close help", theme);
            }
        }
        Overlay::None => {
            let mut add_goal = |spans: &mut Vec<Span<'static>>| {
                let Some(badge) = state.goal_badge() else {
                    return;
                };
                if !spans.is_empty() {
                    spans.push(Span::styled(" · ", Style::new().fg(theme.border)));
                }
                let label = Span::styled(
                    badge.label(),
                    Style::new()
                        .fg(theme.accent_soft)
                        .add_modifier(Modifier::UNDERLINED),
                );
                *goal = Some((spans.iter().map(Span::width).sum(), label.width()));
                spans.push(label);
            };
            let add_binding =
                |spans: &mut Vec<Span<'static>>, id: &str, default: &'static str, label: &str| {
                    let key = state.short_hint(id, default, "");
                    if !key.is_empty() {
                        add_key_hint(spans, &key, label, theme);
                    }
                };
            if state.user_shell == UserShell::Editing {
                add_key_hint(&mut spans, "Enter", "run locally", theme);
                add_key_hint(&mut spans, "Esc", "discard command", theme);
            } else if state.user_shell == UserShell::Running {
                add_key_hint(&mut spans, "Esc / Ctrl+C", "cancel command", theme);
                add_key_hint(&mut spans, "PgUp / PgDn", "scroll", theme);
            } else if state.can_close_shell_review() {
                add_key_hint(&mut spans, "Esc / F12", "return to Mini", theme);
                add_key_hint(&mut spans, "PgUp / PgDn", "scroll", theme);
            } else if state.worker_parent.is_some() {
                add_binding(&mut spans, "session.parent", "Ctrl+X ↑", "parent");
                if state.keymap.retain_help("Ctrl+X ← / →") {
                    add_binding(&mut spans, "", "Ctrl+X ← →", "siblings");
                } else {
                    add_binding(&mut spans, "session.child.previous", "Ctrl+X ←", "previous");
                    add_binding(&mut spans, "session.child.next", "Ctrl+X →", "next");
                }
                add_binding(&mut spans, "session.list", "Ctrl+L", "sessions");
                add_binding(&mut spans, "session.new", "Ctrl+N", "new chat");
                if state.keymap.retain_help("PgUp / PgDn") {
                    add_key_hint(&mut spans, "PgUp / PgDn", "scroll", theme);
                } else {
                    add_binding(&mut spans, "session.page.up", "PgUp", "up");
                    add_binding(&mut spans, "session.page.down", "PgDn", "down");
                }
                add_key_hint(&mut spans, "Esc ×2", "quit", theme);
            } else if state.busy {
                add_key_hint(&mut spans, "Esc / Ctrl+C", "cancel turn", theme);
                if state.foreground_shells().next().is_some() {
                    add_key_hint(&mut spans, "Ctrl+B", "background", theme);
                    // Measure only the keycap and label just appended. A
                    // transcript row containing these words never qualifies.
                    if let [prefix @ .., key, label] = spans.as_slice() {
                        *background = Some((
                            prefix.iter().map(Span::width).sum(),
                            key.width() + label.width(),
                        ));
                    }
                }
                add_goal(&mut spans);
                if !state.cancelling && !state.has_files() {
                    add_key_hint(
                        &mut spans,
                        "Ctrl+S",
                        if state.pending_steer_id().is_some() {
                            "review pending"
                        } else {
                            "steer"
                        },
                        theme,
                    );
                    if state
                        .session_id
                        .is_some_and(|session| state.followups.running(session))
                    {
                        let queue = if state.keymap.queue_on_f8() {
                            "Ctrl+Q / F8"
                        } else {
                            "Ctrl+Q"
                        };
                        add_key_hint(&mut spans, queue, "queue", theme);
                    }
                }
                if state.keymap.retain_help("PgUp / PgDn") {
                    add_key_hint(&mut spans, "PgUp / PgDn", "scroll", theme);
                } else {
                    add_binding(&mut spans, "session.page.up", "PgUp", "up");
                    add_binding(&mut spans, "session.page.down", "PgDn", "down");
                }
                add_binding(&mut spans, "session.list", "Ctrl+L", "sessions");
                add_binding(&mut spans, "session.new", "Ctrl+N", "new session");
            } else if state.has_fast_prefix() {
                add_key_hint(&mut spans, "Enter", "review Fast · est. 2×", theme);
                add_key_hint(&mut spans, "Esc", "standard prompt", theme);
            } else if state.quit_armed {
                add_key_hint(&mut spans, "Esc / Ctrl+C", "again to quit", theme);
                add_binding(&mut spans, "mode.cycle", "Tab", "mode");
                add_key_hint(&mut spans, "Enter", "send", theme);
                add_binding(&mut spans, "session.new", "Ctrl+N", "new");
                add_binding(&mut spans, "session.list", "Ctrl+L", "sessions");
                add_binding(&mut spans, "", "Ctrl+U", "undo");
                add_key_hint(&mut spans, "?", "help", theme);
            } else {
                add_goal(&mut spans);
                if !state.view.prompt_hints && goal.is_some() {
                    return Line::from(spans);
                }
                add_binding(&mut spans, "mode.cycle", "Tab", "mode");
                add_key_hint(&mut spans, "Enter", "send", theme);
                add_key_hint(&mut spans, "?", "help", theme);
                add_key_hint(&mut spans, "Ctrl+P", "commands", theme);
                add_key_hint(&mut spans, "Esc ×2", "quit", theme);
                add_binding(&mut spans, "input.newline", "Shift+Enter", "newline");
                add_binding(&mut spans, "session.new", "Ctrl+N", "new");
                add_binding(&mut spans, "session.list", "Ctrl+L", "sessions");
                add_binding(&mut spans, "", "Ctrl+U", "undo");
                if state.composer.is_empty() && !state.has_files() && !state.mode.is_read_only() {
                    add_key_hint(&mut spans, "!", "shell", theme);
                }
                if state.composer.is_empty() && !state.has_files() && state.tool_count() > 0 {
                    add_key_hint(&mut spans, "t", "latest card", theme);
                } else {
                    add_key_hint(&mut spans, "↑ ↓", "history", theme);
                }
                add_binding(&mut spans, "settings.open", "F3", "view");
            }
        }
    }
    // Only generated key-hint tokens. Never rewrite titles, tool text,
    // custom prompts or user content. All replacements occupy the same cells.
    if state.ascii_mini() {
        for span in &mut spans {
            let token = match span.content.as_ref() {
                " · " => " - ",
                " Esc ×2 " => " Esc x2 ",
                " ↑ ↓ " => " ^ v ",
                _ => continue,
            };
            span.content = token.into();
        }
    }
    Line::from(spans)
}

fn add_completion_hint(
    state: &AppState,
    spans: &mut Vec<Span<'static>>,
    key: &str,
    label: &str,
    theme: &Theme,
) {
    match state.keymap.popup_hint(key) {
        None => add_key_hint(spans, key, label, theme),
        Some(keys) if keys.is_empty() => {}
        Some(keys) if label == "run" && state.keymap.popup_fills() => {
            add_key_hint(spans, &keys, "choose", theme);
            add_key_hint(spans, "Enter", "confirm fill", theme);
        }
        Some(keys) => add_key_hint(spans, &keys, label, theme),
    }
}

fn add_picker_submit(spans: &mut Vec<Span<'static>>, state: &AppState, label: &str, theme: &Theme) {
    if let Some(key) = state.picker_submit_hint() {
        add_key_hint(spans, &key, label, theme);
    }
}

fn add_key_hint(spans: &mut Vec<Span<'static>>, key: &str, label: &str, theme: &Theme) {
    if !spans.is_empty() {
        spans.push(Span::styled(" · ", Style::new().fg(theme.border)));
    }
    spans.push(Span::styled(format!(" {key} "), theme.keycap()));
    spans.push(Span::styled(
        format!(" {label}"),
        Style::new().fg(theme.muted),
    ));
}

// ---------------------------------------------------------------------------
// Completion popups (anchored above the composer)
// ---------------------------------------------------------------------------

/// Geometry shared by the popups anchored above the composer.
#[derive(Debug, Clone, Copy)]
struct PopupChrome {
    area: Rect,
    composer_area: Rect,
}

struct FilePaint {
    preview: Option<PathPage>,
    recent: Option<bool>,
    worker: Option<usize>,
}

fn render_completion_popups(
    frame: &mut Frame,
    area: Rect,
    composer_area: Rect,
    state: &AppState,
    theme: &Theme,
) -> (Option<FilePaint>, Option<CompletionLabels>) {
    let chrome = PopupChrome {
        area,
        composer_area,
    };
    match &state.overlay {
        Overlay::Slash {
            query,
            selected,
            matches,
        } => {
            return (
                None,
                render_slash_popup(frame, chrome, state, query, *selected, matches, theme),
            )
        }
        Overlay::Files {
            query,
            selected,
            matches,
            ..
        } if state.prompt_available() => {
            return render_file_popup(frame, chrome, state, query, *selected, matches, theme)
                .map_or((None, None), |(paint, labels)| (Some(paint), labels));
        }
        _ => {}
    }
    (None, None)
}

fn popup_rect(area: Rect, composer_area: Rect, width: u16, desired_height: u16) -> Option<Rect> {
    if area.width < 24 || area.height < 6 {
        return None;
    }
    let width = width.min(area.width);
    if width < 12 {
        return None;
    }
    let bottom = if composer_area.y > area.y {
        composer_area.y
    } else {
        area.y.saturating_add(area.height)
    };
    let available = bottom.saturating_sub(area.y);
    if available < 4 {
        return None;
    }
    let height = desired_height.min(available);
    let x = area
        .x
        .saturating_add(2)
        .min(area.x.saturating_add(area.width.saturating_sub(width)));
    let y = bottom.saturating_sub(height).max(area.y);
    Some(Rect::new(x, y, width, height))
}

fn popup_block(title: String, theme: &Theme) -> Block<'static> {
    Block::new()
        .borders(Borders::ALL)
        .border_style(theme.focus_border())
        .style(Style::new().bg(theme.surface).fg(theme.text))
        .title(Line::from(vec![
            Span::styled(
                "◆",
                Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                title,
                Style::new()
                    .fg(theme.accent_soft)
                    .add_modifier(Modifier::BOLD),
            ),
        ]))
}

fn render_slash_popup(
    frame: &mut Frame,
    chrome: PopupChrome,
    state: &AppState,
    query: &str,
    selected: usize,
    matches: &[usize],
    theme: &Theme,
) -> Option<CompletionLabels> {
    let PopupChrome {
        area,
        composer_area,
    } = chrome;
    let visible_rows = matches.len().clamp(1, BuiltinCommand::ALL.len() + 1);
    // On short, wide terminals use two columns so custom commands are
    // discoverable alongside the full palette. Down still follows list order.
    let available = composer_area.y.saturating_sub(area.y).saturating_sub(2);
    let columns = if area.width >= 124 && visible_rows > usize::from(available) {
        2
    } else {
        1
    };
    let width = area.width.saturating_sub(4).min(82 * columns as u16);
    let desired_height = u16::try_from(visible_rows.div_ceil(columns) + 2).unwrap_or(u16::MAX);
    let rect = popup_rect(area, composer_area, width, desired_height)?;
    let title = if query.is_empty() {
        " commands ".to_owned()
    } else {
        format!(" /{query} ")
    };
    frame.render_widget(Clear, rect);
    let mut block = popup_block(state.keymap.popup_title(title, rect.width), theme);
    // At the one-row boundary the composer already supplies a divider.
    // Share it so the last command stays visible and clickable, including
    // when a project command replaces a built-in at the end of the list.
    if rect.bottom() == composer_area.y && desired_height == rect.height.saturating_add(1) {
        block = block.borders(Borders::TOP | Borders::LEFT | Borders::RIGHT);
    }
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    if inner.width == 0 || inner.height == 0 {
        return None;
    }
    let mut labels = ((state.view.mouse_capture
        || state.command_input.is_some()
        || state.keymap.has_popup_keys())
        && state.prompt_available())
    .then(|| CompletionLabels::new(rect));
    let total_width = usize::from(inner.width);
    let inner_height = usize::from(inner.height);
    if matches.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "No matching commands",
                Style::new().fg(theme.muted).add_modifier(Modifier::ITALIC),
            ))),
            inner,
        );
        return None;
    }
    let window = visible_window(selected, matches.len(), inner_height * columns);
    // Prefer the column containing per-command agent/model/subtask hints.
    // Users need to see which runner will execute a command before selecting it.
    let has_overrides = |column: usize| {
        matches
            .iter()
            .skip(window + column * inner_height)
            .take(inner_height)
            .filter_map(|&index| state.commands.get(index))
            .any(|command| command.agent.is_some() || command.model.is_some() || command.subtask)
    };
    let left_width = if columns == 1 {
        total_width
    } else {
        let wider = total_width.saturating_sub(54).min(82);
        match (has_overrides(0), has_overrides(1)) {
            (true, false) => wider,
            (false, true) => total_width - wider,
            _ => total_width / 2,
        }
    };
    for column in 0..columns {
        let inner_width = if column == 0 {
            left_width
        } else {
            total_width - left_width
        };
        let mut lines: Vec<Line<'static>> = Vec::new();
        let offset = window + column * inner_height;
        for (position, &command_index) in matches.iter().enumerate().skip(offset).take(inner_height)
        {
            let Some(command) = state.commands.get(command_index) else {
                continue;
            };
            let is_selected = position == selected;
            let label = format!("/{}", command.name);
            // Native names are ASCII. Keep the selection marker, padded verb
            // and any extra name gap outside the shortcut's width budget.
            let name_width = label.chars().count();
            let gap = name_width >= 12;
            let room = inner_width.saturating_sub(2 + name_width.max(12) + if gap { 2 } else { 0 });
            let description = state.command_description(command, Some(room));
            // T98: surface per-invocation execution fields in the palette row
            // (`agent: … · model: … · subtask`).
            let detail = match command.overrides_summary() {
                Some(summary) => format!("{description}  ·  {summary}"),
                None => description.into_owned(),
            };
            // Long names otherwise run directly into their description.
            let detail = if gap { format!("  {detail}") } else { detail };
            // Two cells precede the verb (the cursor and a space).
            // Exclude clipped names and leave the outside border inert.
            if let Some(labels) = labels.as_mut().filter(|_| {
                Span::raw(label.as_str()).width() + 2 <= inner_width
                    && !command
                        .name
                        .chars()
                        .any(|c| c.is_control() || c.is_whitespace())
            }) {
                labels.add(
                    Rect::new(
                        inner.x + (column * left_width) as u16,
                        inner.y + lines.len() as u16,
                        inner_width as u16,
                        1,
                    ),
                    position,
                    command_index,
                    command,
                );
            }
            let (line, offers_arguments) = completion_row(
                is_selected,
                inner_width,
                theme,
                &label,
                &detail,
                command.hint.as_deref(),
                is_selected && state.argument_choice(command_index).is_some(),
            );
            if let Some(labels) = labels.as_mut().filter(|_| offers_arguments) {
                labels.offer_arguments(position, command_index, command);
            }
            lines.push(line);
        }
        let column = Rect::new(
            inner.x + (column * left_width) as u16,
            inner.y,
            inner_width as u16,
            inner.height,
        );
        frame.render_widget(Paragraph::new(Text::from(lines)), column);
    }
    labels
}

fn render_file_popup(
    frame: &mut Frame,
    chrome: PopupChrome,
    state: &AppState,
    query: &str,
    selected: usize,
    matches: &[FileMatch],
    theme: &Theme,
) -> Option<(FilePaint, Option<CompletionLabels>)> {
    let PopupChrome {
        area,
        composer_area,
    } = chrome;
    let matches = if state.file_menu.awaiting_scan() {
        &[][..]
    } else {
        matches
    };
    let workers = if state.file_menu.awaiting_scan() {
        &[][..]
    } else {
        state.file_menu.workers.names()
    };
    let count = matches.len() + workers.len();
    let visible_rows = count.clamp(1, MAX_COMPLETION_ITEMS);
    // Interactive search rejects controls. The public in-memory renderer
    // can also receive caller-provided rows. Require single-line symbols
    // before turning grapheme lengths into byte offsets.
    if matches
        .iter()
        .any(|file| file.path.chars().any(char::is_control))
    {
        return None;
    }
    let width = area.width.saturating_sub(4).min(74);
    let space = popup_rect(area, composer_area, width, u16::MAX)?;
    // Reserve an aligned source column only in a mixed menu. A file
    // literally named "worker  @general" must still be identifiable.
    let tag = |path: &str| {
        if workers.is_empty() {
            ""
        } else if path.ends_with('/') {
            "folder  "
        } else {
            "file    "
        }
    };
    let paths = file_paths::Layout::new(
        matches,
        selected,
        usize::from(width.saturating_sub(4)).saturating_sub(tag("").len()),
        usize::from(space.height.saturating_sub(2)),
        state.file_menu.preview.map_or(0, |page| page.index),
    );
    let desired_height = u16::try_from(visible_rows + paths.lines.len() + 2).unwrap_or(u16::MAX);
    let rect = popup_rect(area, composer_area, width, desired_height)?;
    use super::file_search::Status;
    let status = match state.file_menu.status {
        Status::Searching => " · searching",
        Status::Partial => " · partial",
        Status::Unavailable => " · unavailable",
        Status::Idle | Status::Ready => "",
    };
    let directory = state.file_menu.directory;
    let folders_only = state.context_folders();
    let picking = !directory || query.is_empty() || state.file_menu.navigated;
    let recent = query.is_empty()
        && state.file_menu.is_recent(selected)
        && matches.get(selected).is_some()
        && rect.width >= 40
        && paths.page.is_none_or(|page| page.count == 1);
    let confirm = recent && state.confirming_forget();
    let title = if confirm {
        " Ctrl+D again to forget suggestion ".to_owned()
    } else if directory
        && state.file_menu.forgot_recent
        && matches!(state.file_menu.status, Status::Ready | Status::Partial)
        && paths.page.is_none_or(|page| page.count == 1)
        && rect.width >= 40
    {
        " /cd · Forgot the recent directory ".to_owned()
    } else if let Some(page) = paths.page.filter(|page| page.count > 1) {
        let keys = if rect.width < 22 {
            "Pg↑ Pg↓"
        } else {
            "PgUp/PgDn"
        };
        format!(" {}/{} {keys}{status} ", page.index + 1, page.count)
    } else if folders_only {
        format!(" /context dir · folders{status} ")
    } else if directory {
        let action = if picking {
            "Enter fill"
        } else {
            "Enter typed path"
        };
        let usual = if state.keymap.has_popup_keys() {
            state
                .keymap
                .popup_title(format!(" /cd{status} "), rect.width)
        } else if rect.width < 54 {
            format!(" /cd{status} · Tab drill ")
        } else {
            format!(" /cd{status} · Tab drill · ↑↓ choose · {action} ")
        };
        if let Some(folder) = state.picker_location().filter(|_| rect.width >= 22) {
            let full = format!("{usual}· from {folder} ");
            let room = usize::from(rect.width.saturating_sub(3));
            if Span::raw(&full).width() <= room {
                full
            } else {
                let prefix = format!(" /cd{status} · from ");
                let path =
                    file_paths::tail(folder, room.saturating_sub(Span::raw(&prefix).width() + 1));
                format!("{prefix}{path} ")
            }
        } else {
            usual
        }
    } else {
        let mut hint = if !workers.is_empty()
            && !matches.is_empty()
            && rect.width >= 54
            && !state.keymap.has_popup_keys()
        {
            " · ↑ workers".to_owned()
        } else {
            String::new()
        };
        if rect.width >= 48 {
            if let Some(key) = state.completion_skill_hint() {
                let full = format!("{hint} · {key} skills");
                // Frame corners, marker, spaces, and at least the files
                // label or a shortened query must fit along with the key.
                if Span::raw(&full).width() + status.chars().count() + 10 <= usize::from(rect.width)
                {
                    hint = full;
                }
            }
        }
        let title = if query.is_empty() {
            format!(" files{status}{hint} ")
        } else {
            let budget = usize::from(rect.width)
                .saturating_sub(status.chars().count() + Span::raw(&hint).width() + 6);
            let query = tail_display(&markdown::sanitize(query), budget);
            format!(" @{query}{status}{hint} ")
        };
        state.keymap.popup_title(title, rect.width)
    };
    frame.render_widget(Clear, rect);
    let block = popup_block(title, theme);
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    if inner.width == 0 || inner.height == 0 {
        return None;
    }
    let inner_width = usize::from(inner.width);
    let inner_height = usize::from(inner.height).saturating_sub(paths.lines.len());
    let mut lines: Vec<Line<'static>> = Vec::new();
    let window = visible_window(selected, count, inner_height);
    let visible = window..count.min(window + inner_height);
    let mut worker_labels = Vec::new();
    if count == 0 {
        let message = match state.file_menu.status {
            Status::Searching if directory || folders_only => "Finding directories…",
            Status::Searching => "Searching workspace…",
            Status::Partial => "Search limit reached · narrow the query",
            Status::Unavailable if directory || folders_only => "Directory suggestions unavailable",
            Status::Unavailable => "Workspace search unavailable",
            _ if folders_only => "No matching folders",
            _ if directory => "No matching directories",
            _ if state.workspace_files.is_empty() => "No workspace files indexed",
            _ => "No matching workspace files",
        };
        lines.push(Line::from(Span::styled(
            message,
            Style::new().fg(theme.muted).add_modifier(Modifier::ITALIC),
        )));
    } else {
        for position in visible.clone() {
            let is_selected = picking && position == selected;
            let marker = if is_selected { "▸ " } else { "  " };
            let marker_style = Style::new().fg(theme.accent).add_modifier(Modifier::BOLD);
            let mut spans = vec![Span::styled(marker, marker_style)];
            if let Some(file) = matches.get(position) {
                if !workers.is_empty() {
                    spans.push(Span::styled(tag(&file.path), theme.muted_style()));
                }
                let shown = &paths.labels[position];
                if *shown == file.path {
                    spans.extend(highlighted_path(
                        &file.path,
                        &file.indices,
                        is_selected,
                        theme,
                    ));
                } else {
                    spans.push(path_span(shown.to_string(), false, is_selected, theme));
                }
            } else {
                let name = &workers[position - matches.len()];
                let label = format!("worker  @{name}");
                if label.len() + 2 <= inner_width {
                    spans.push(Span::styled("worker  ", Style::new().fg(theme.accent_soft)));
                    spans.push(path_span(format!("@{name}"), false, is_selected, theme));
                    worker_labels.push((position, name, label));
                } else {
                    spans.push(Span::styled("worker  widen", theme.muted_style()));
                }
            }
            let mut line = Line::from(spans);
            if directory && state.file_menu.is_recent(position) && line.width() + 8 <= inner_width {
                line.spans
                    .push(Span::styled("  recent", theme.muted_style()));
            }
            if is_selected {
                let padding = inner_width.saturating_sub(line.width());
                if padding > 0 {
                    line.spans.push(Span::styled(
                        " ".repeat(padding),
                        Style::new().bg(theme.selection_bg),
                    ));
                }
                line.style = Style::new().bg(theme.selection_bg);
            }
            lines.push(line);
        }
    }
    lines.extend(
        paths
            .lines
            .into_iter()
            .map(|line| line.style(Style::new().fg(theme.accent))),
    );
    frame.render_widget(Paragraph::new(Text::from(lines)), inner);
    let mut labels = (state.view.mouse_capture || state.keymap.has_popup_keys())
        .then(|| CompletionLabels::new(rect));
    let mut worker = None;
    let row_at = |position: usize| {
        Rect::new(
            inner.x,
            inner.y + (position - window) as u16,
            inner.width,
            1,
        )
    };
    for (position, name, label) in worker_labels {
        let row = row_at(position);
        if painted_path(frame, row, &label) {
            if selected == position {
                worker = Some(position);
            }
            if let Some(labels) = &mut labels {
                labels.add_worker(row, position, name);
            }
        }
    }
    if let Some(labels) = &mut labels {
        for (position, file) in matches.iter().enumerate().skip(window).take(inner_height) {
            let row = row_at(position);
            let shown = &paths.labels[position];
            if !shown.is_empty() && painted_path(frame, row, &format!("{}{shown}", tag(&file.path)))
            {
                labels.add_path(row, position, &file.path, *shown == file.path);
            }
        }
    }
    Some((
        FilePaint {
            worker,
            preview: paths.page,
            recent: (recent && inner_height > 0).then_some(confirm),
        },
        labels,
    ))
}

/// Check the actual cells after layout and grapheme rendering. Preview
/// lines and names clipped by the terminal itself are never targets.
fn painted_path(frame: &mut Frame, row: Rect, path: &str) -> bool {
    painted_text(frame, row, row.x.saturating_add(2), path)
}

fn painted_text(frame: &mut Frame, row: Rect, mut x: u16, mut path: &str) -> bool {
    let buf = frame.buffer_mut();
    while !path.is_empty() && x < row.right() {
        let cell = buf[(x, row.y)].symbol();
        if cell.is_empty() {
            return false;
        }
        let Some(rest) = path.strip_prefix(cell) else {
            return false;
        };
        path = rest;
        x = x.saturating_add(Span::raw(cell).width().max(1) as u16);
    }
    path.is_empty() && x <= row.right()
}

fn highlighted_path(
    path: &str,
    indices: &[usize],
    selected: bool,
    theme: &Theme,
) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut buffer = String::new();
    let mut current_matched: Option<bool> = None;
    for (index, ch) in path.chars().enumerate() {
        let matched = indices.binary_search(&index).is_ok();
        match current_matched {
            Some(flag) if flag == matched => buffer.push(ch),
            Some(flag) => {
                spans.push(path_span(
                    std::mem::take(&mut buffer),
                    flag,
                    selected,
                    theme,
                ));
                current_matched = Some(matched);
                buffer.push(ch);
            }
            None => {
                current_matched = Some(matched);
                buffer.push(ch);
            }
        }
    }
    if let Some(flag) = current_matched {
        if !buffer.is_empty() {
            spans.push(path_span(buffer, flag, selected, theme));
        }
    }
    spans
}

fn path_span(text: String, matched: bool, selected: bool, theme: &Theme) -> Span<'static> {
    let mut style = if matched {
        Style::new().fg(theme.accent).add_modifier(Modifier::BOLD)
    } else {
        Style::new().fg(theme.text)
    };
    if selected {
        style = style.bg(theme.selection_bg);
    }
    Span::styled(text, style)
}

fn completion_row(
    selected: bool,
    width: usize,
    theme: &Theme,
    label: &str,
    detail: &str,
    hint: Option<&str>,
    prepare: bool,
) -> (Line<'static>, bool) {
    let marker = if selected { "▸ " } else { "  " };
    let label_style = if selected {
        Style::new().fg(theme.accent).add_modifier(Modifier::BOLD)
    } else {
        Style::new().fg(theme.text).add_modifier(Modifier::BOLD)
    };
    let mut spans = vec![
        Span::styled(
            marker,
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("{label:<12}"), label_style),
        Span::styled(detail.to_owned(), Style::new().fg(theme.muted)),
    ];
    if let Some(hint) = hint {
        spans.push(Span::styled(
            format!("  {hint}"),
            Style::new()
                .fg(theme.secondary)
                .add_modifier(Modifier::ITALIC),
        ));
    }
    let mut line = Line::from(spans);
    let arguments = Span::styled("  → args", Style::new().fg(theme.accent));
    let offers_arguments = prepare && line.width() + arguments.width() <= width;
    if offers_arguments {
        line.spans.push(arguments);
    }
    if selected {
        let padding = width.saturating_sub(line.width());
        if padding > 0 {
            line.spans.push(Span::styled(
                " ".repeat(padding),
                Style::new().bg(theme.selection_bg),
            ));
        }
        line.style = Style::new().bg(theme.selection_bg);
    }
    (line, offers_arguments)
}

fn visible_window(selected: usize, len: usize, height: usize) -> usize {
    if height == 0 || len <= height {
        return 0;
    }
    let selected = selected.min(len - 1);
    selected.saturating_sub(height.saturating_sub(1))
}

// ---------------------------------------------------------------------------
// Modal overlays
// ---------------------------------------------------------------------------

fn chat_copy(frame: &mut Frame, menu: &super::clipboard::ChatCopy) -> bool {
    let area = frame.area();
    let theme = Theme::default();
    frame.render_widget(Clear, area);
    frame.render_widget(Block::new().style(theme.base()), area);
    let rect = centered_rect(area, 66, 10);
    let block = modal_block("Copy session transcript".into(), theme.accent, &theme);
    let inner = block.inner(rect);
    let rows = vec![
        Line::raw(format!("Session {}", menu.session)),
        Line::raw(format!(
            "{} {} · {} bytes",
            menu.messages,
            if menu.messages == 1 {
                "message"
            } else {
                "messages"
            },
            menu.bytes
        )),
        Line::default(),
        Line::raw("Only loaded user and assistant text."),
        Line::raw("Excludes attachments, folded prompts, tools and thinking."),
        Line::styled(
            "Other apps can read the clipboard.",
            Style::new().fg(theme.warning),
        ),
        Line::default(),
        Line::styled(
            "Ctrl+Y Copy transcript   Esc Cancel",
            Style::new().fg(theme.accent_soft),
        ),
    ];
    if menu.interrupted
        || rows.len() > usize::from(inner.height)
        || rows
            .iter()
            .any(|line| line.width() > usize::from(inner.width))
    {
        let hint = if menu.interrupted {
            "Review interrupted · Esc Cancel"
        } else {
            "Enlarge to copy · Esc Cancel"
        };
        frame.render_widget(Paragraph::new(hint).style(theme.muted_style()), area);
        return false;
    }
    frame.render_widget(block, rect);
    frame.render_widget(Paragraph::new(rows), inner);
    true
}

/// Approval belongs to this draw only and requires every path cluster,
/// including trailing blanks at a wrap boundary, to fit on the screen.
fn directory_copy(frame: &mut Frame, menu: &super::clipboard::DirectoryCopy) -> Option<bool> {
    let area = frame.area();
    let theme = Theme::default();
    frame.render_widget(Clear, area);
    frame.render_widget(Block::new().style(theme.base()), area);
    let room = usize::from(area.width.saturating_sub(2));
    let path = &menu.path;
    let rows = if room >= 34 && area.height >= 7 {
        markdown::wrap_ranges(path, room, WrapMode::Hard)
            .into_iter()
            .map(|part| workspace_paths::path_line(&path[part]))
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    if rows.is_empty()
        || rows.len() + 6 > usize::from(area.height)
        || rows.iter().any(|line| line.width() > room)
    {
        frame.render_widget(
            Paragraph::new("Enlarge to copy · Esc cancels").style(theme.muted_style()),
            area,
        );
        return None;
    }
    let options: &[&str] = if menu.reviewing_reveal {
        &[]
    } else if !menu.reveal_available {
        &["Ctrl+W Workspaces"]
    } else if room >= "Ctrl+R Reveal folder   Ctrl+W Workspaces".len() {
        &["Ctrl+R Reveal folder   Ctrl+W Workspaces"]
    } else {
        &["Ctrl+R Reveal folder", "Ctrl+W Workspaces"]
    };
    // Keep Copy usable on a short terminal, with no actionable hidden shortcuts.
    let options = if rows.len() + 6 + options.len() <= usize::from(area.height) {
        options
    } else {
        &[]
    };
    let rect = centered_rect(area, area.width, (rows.len() + options.len() + 6) as u16);
    let title = if menu.reviewing_reveal {
        "Reveal working directory"
    } else if menu.consumes_command() {
        "Copy working directory"
    } else {
        "Working directory"
    };
    let block = modal_block(title.into(), theme.accent, &theme);
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let mut content = vec![Line::styled("Absolute path", theme.muted_style())];
    content.extend(rows);
    content.push(if menu.paste_blocked {
        Line::styled("Paste ignored", theme.muted_style())
    } else {
        Line::default()
    });
    let (warning, controls) = if menu.reviewing_reveal {
        (
            "Show folder in file manager?",
            "Ctrl+O Reveal folder   Esc Cancel",
        )
    } else {
        (
            "Other apps can read the clipboard",
            "Ctrl+Y Copy path   Esc Cancel",
        )
    };
    content.push(Line::styled(warning, Style::new().fg(theme.warning)));
    let hints = Style::new().fg(theme.accent_soft);
    content.push(Line::styled(controls, hints));
    content.extend(options.iter().map(|&line| Line::styled(line, hints)));
    frame.render_widget(Paragraph::new(content), inner);
    Some(!options.is_empty())
}

fn centered_rect(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    Rect::new(x, y, width, height)
}

fn render_compaction_review(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &Theme,
) -> bool {
    let rect = centered_rect(area, area.width.saturating_sub(2).min(62), 7);
    let block = modal_block("Compact this chat?".into(), theme.accent, theme);
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    if !state.compaction_target_current() {
        frame.render_widget(Paragraph::new("Chat or draft changed · Esc closes"), inner);
        return false;
    }
    if inner.width < 54 || inner.height < 5 {
        frame.render_widget(Paragraph::new("Widen to review · Esc cancels"), inner);
        return false;
    }
    let lines = vec![
        Line::from("Send saved messages to a model for a summary."),
        Line::from("Your draft and staged files stay here."),
        Line::styled(
            if state.turn_redo.is_some() {
                "This may use credits and will clear your turn redo."
            } else {
                "This may use provider credits."
            },
            Style::new().fg(theme.warning),
        ),
        Line::default(),
        Line::styled(
            "Ctrl+Y Compact chat · Esc Cancel",
            Style::new().fg(theme.accent),
        ),
    ];
    frame.render_widget(Paragraph::new(lines), inner);
    true
}

fn render_modal_overlays(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &Theme,
    width: usize,
    dock: bool,
) -> ModalLayout {
    let mut help = None;
    let mut navigation = None;
    let mut agent_page = None;
    let mut fork_list = None;
    let mut job_list = None;
    let mut worker_list = None;
    let mut painted_skill = None;
    let mut queue_list = None;
    let mut media = None;
    let mut overview = sidebar::DrawerLayout::default();
    let mut tab_picker = None;
    let mut local_session = None;
    let mut saved_ready = false;
    let mut delete_visible = false;
    let mut memory_visible = false;
    let mut draft_list = None;
    let mut palette = palette::Paint::default();
    let mut exit_visible = false;
    let mut fast_visible = false;
    let mut compact_visible = false;
    match &state.overlay {
        Overlay::Model { selected } => models::render_picker(frame, area, state, *selected, theme),
        Overlay::Sessions { .. } => {
            if let Some(panel) = state.current_saved_search() {
                saved_ready = saved_search::draw(frame, panel, theme);
            } else {
                local_session = render_session_picker(
                    frame,
                    area,
                    state,
                    theme,
                    &mut delete_visible,
                    &mut tab_picker,
                )
            }
        }
        Overlay::Credentials(form) if state.credential_owner() => {
            credentials::draw(frame, area, form, theme)
        }
        Overlay::McpPrompt(menu) => mcp_prompt::draw(frame, area, menu, theme),
        Overlay::Mcp(menu) => mcp::draw(frame, area, menu, theme, state.empty_help_draft()),
        Overlay::Workspaces(menu) => {
            tab_picker = render_workspaces(frame, area, state, menu, theme)
        }
        Overlay::Tabs { .. } => tab_picker = render_tab_picker(frame, area, state, theme),
        Overlay::Debug(_)
        | Overlay::Todos(_)
        | Overlay::Handoffs(_)
        | Overlay::Approvals(_)
        | Overlay::Update(_)
        | Overlay::Aside(_)
        | Overlay::Goal(_)
        | Overlay::ChatCopy(_)
        | Overlay::DirectoryCopy(_)
        | Overlay::AttachmentReview(_)
        | Overlay::TurnRedo(_)
        | Overlay::PendingSteers(_) => {}
        Overlay::Lineage(menu) => render_lineage(frame, area, menu, theme),
        Overlay::Queue(menu) => queue_list = render_queue(frame, area, state, menu, theme),
        Overlay::Media(menu) => {
            media = media::render_browser(frame, area, menu, theme, state, dock);
        }
        Overlay::Jobs(menu) => {
            job_list = jobs::draw(
                frame,
                area,
                state,
                menu,
                theme,
                &super::keymap::Activity::Jobs.hints(&state.keymap),
            );
        }
        Overlay::Workers(menu) => {
            worker_list = workers::draw(
                frame,
                area,
                state,
                menu,
                theme,
                &super::keymap::Activity::Workers.hints(&state.keymap),
            );
        }
        Overlay::ToolOutput(_) => {}
        Overlay::UsageHistory(menu) => usage::draw(frame, area, menu, state, theme),
        Overlay::Overview(menu) => overview = sidebar::drawer(frame, area, state, menu, theme),
        Overlay::Highlights(menu) => highlights::draw(frame, area, menu, theme),
        Overlay::Stats(menu) => {
            stats::draw(frame, menu, theme, !state.monochrome());
        }
        Overlay::Diagnostics(menu) => diagnostics::draw(frame, area, menu, &state.problems, theme),
        Overlay::Palette(menu) if menu.review.is_some() => {
            compact_visible = render_compaction_review(frame, area, state, theme);
        }
        Overlay::Palette(menu) => palette = palette::draw(frame, area, state, menu, theme),
        Overlay::Excerpt(review) if review.find.is_some() && !review.ticket.current(state) => {}
        Overlay::Excerpt(review) => excerpt::draw(frame, area, review, theme),
        Overlay::Export(menu) => export::draw(frame, area, menu, theme),
        Overlay::Fork(menu) => fork_list = fork::draw(frame, area, state, menu, theme),
        Overlay::Fast(review) => {
            fast_visible = render_fast_review(frame, area, state, review, theme)
        }
        Overlay::Agent { selected } => {
            agent_page = render_agent_picker(frame, area, state, *selected, theme)
        }
        Overlay::Navigation { .. } if super::find::active(state) => {}
        Overlay::Skills { .. } | Overlay::Navigation { .. } => {
            navigation = render_navigation(frame, area, state, theme, width, &mut painted_skill)
        }
        Overlay::SavedDrafts(panel)
            if state.tab_idle()
                && state.stash_available()
                && (!state.draft_picker_blurred()
                    || !panel.filter.active() && !panel.shows_text())
                && state.session_id == Some(panel.session) =>
        {
            draft_list = stash::draw(frame, area, state, panel, theme);
        }
        Overlay::Stash { selected, deleting } if state.stash_available() => {
            let visible = render_stash(
                frame,
                area,
                state,
                *selected,
                *deleting,
                theme,
                &mut draft_list,
            );
            delete_visible = *deleting && visible;
            memory_visible = visible;
        }
        Overlay::Variants {
            model,
            choices,
            selected,
        } => {
            let area = centered_rect(area, 64, choices.len() as u16 + 2);
            let block = modal_block(format!("Reasoning effort · {model}"), theme.accent, theme);
            let inner = block.inner(area);
            let height = usize::from(inner.height);
            let offset = visible_window(*selected, choices.len(), height);
            let lines: Vec<_> = choices
                .iter()
                .enumerate()
                .skip(offset)
                .take(height)
                .map(|(index, choice)| {
                    let label =
                        choice.map_or("Default", opencode_core::provider::ReasoningEffort::label);
                    if index == *selected {
                        Line::styled(
                            format!(" › {label}"),
                            Style::new().fg(theme.accent).bg(theme.selection_bg),
                        )
                    } else {
                        Line::raw(format!("   {label}"))
                    }
                })
                .collect();
            frame.render_widget(Clear, area);
            frame.render_widget(block, area);
            frame.render_widget(Paragraph::new(lines), inner);
        }
        Overlay::ConfirmExit => {
            exit_visible = render_exit_review(frame, area, state, theme);
        }
        Overlay::Transcript { selected } => render_view(frame, area, state, *selected, theme),
        Overlay::Settings(menu) => settings::draw(frame, area, menu, state.view, theme),
        Overlay::Help => help = render_help(frame, area, state, theme),
        _ => {}
    }
    let permission = state
        .pending_permission
        .as_ref()
        .and_then(|modal| render_permission_modal(frame, area, modal, state, theme));
    // Never leave the name, masked length or save hint of an inactive
    // editor showing behind a shorter form with different keyboard controls.
    let secret_visible = state.focused_question().is_none()
        && state
            .pending_secret
            .as_ref()
            .is_some_and(|modal| render_secret_modal(frame, area, modal, state, theme));
    let mut question_pointer = QuestionPointer::default();
    let question = render_question_modal(frame, area, state, theme, &mut question_pointer);
    ModalLayout {
        can_dock: None,
        exit_visible,
        fast_visible,
        compact_visible,
        palette,
        failure: None,
        sidebar: None,
        overview,
        media,
        pip: None,
        question,
        question_pointer,
        steer_visible: false,
        secret_visible,
        delete_visible,
        memory_visible,
        draft_list,
        agent_page,
        painted_skill,
        local_session,
        saved_ready,
        file_path: None,
        completion_labels: None,
        navigation,
        tabs: None,
        animated_tabs: false,
        tab_picker,
        queue_labels: Default::default(),
        queue_list,
        fork_list,
        job_list,
        worker_list,
        composer_area: Rect::default(),
        composer_targets: None,
        status: StatusTargets::default(),
        background_hint: None,
        goal_hint: None,
        permission: permission
            .filter(|_| state.pending_secret.is_none() && state.focused_question().is_none()),
        help,
    }
}

/// Count the other broker requests, without disclosing their destinations
/// or adding a partial hint that would obscure the foreground controls.
fn waiting_hint(state: &AppState, title: &mut String, inner: usize) {
    let waiting = state.permission_backlog.len()
        + state.question_backlog.len()
        + state.secret_backlog.len()
        + usize::from(
            state
                .pending_permission
                .as_ref()
                .is_some_and(|p| p.answered.is_none())
                && (state.pending_question.is_some() || state.pending_secret.is_some()),
        )
        + usize::from(
            state.pending_question.is_some()
                && state.pending_secret.as_ref().is_some_and(|s| !s.submitting),
        );
    if waiting != 0 {
        let separator = compact_prompts::Chrome::mini(state).choose(" · ", " - ");
        let hint = format!("{separator}{waiting} waiting");
        if 2 + Span::raw(title.as_str()).width() + Span::raw(hint.as_str()).width() <= inner {
            title.push_str(&hint);
        }
    }
}

fn modal_frame(color: Color, theme: &Theme) -> Block<'static> {
    Block::new()
        .borders(Borders::ALL)
        .border_style(Style::new().fg(color))
        .style(Style::new().bg(theme.surface).fg(theme.text))
}

fn modal_block(title: String, color: Color, theme: &Theme) -> Block<'static> {
    modal_frame(color, theme).title(Line::from(vec![
        Span::styled("◆ ", Style::new().fg(color).add_modifier(Modifier::BOLD)),
        Span::styled(title, Style::new().fg(color).add_modifier(Modifier::BOLD)),
    ]))
}

// ---------------------------------------------------------------------------
// T117: /sessions manager (filter · rename · delete · refresh)
// ---------------------------------------------------------------------------

/// Everything the `/sessions` manager needs to lay out one frame. Bundled in
/// a small view struct so the filter/prefix/row builders stay readable and
/// testable without a frame.
struct SessionPickerView<'a> {
    slots: Vec<uuid::Uuid>,
    state: &'a AppState,
    sessions: &'a [opencode_storage::repository::SessionRecord],
    query: &'a str,
    action: &'a SessionAction,
    error: Option<&'a str>,
    matches: &'a [usize],
    inner_width: usize,
    now_ms: i64,
    theme: &'a Theme,
}

impl SessionPickerView<'_> {
    /// `filter  <query or placeholder>▏  <shown> of <total>` row. The count is
    /// right-aligned and degrades to `shown/total`, then disappears, so the
    /// field stays usable on 24-column terminals.
    fn filter_line(&self) -> Line<'static> {
        let theme = self.theme;
        let total = self.sessions.len();
        let shown = self.matches.len();
        let label = "filter  ";
        let count_full = format!("{shown} of {total}");
        let count_compact = format!("{shown}/{total}");
        let count = if label.len() + count_full.len() + 2 + 8 <= self.inner_width {
            count_full
        } else if label.len() + count_compact.len() + 2 + 4 <= self.inner_width {
            count_compact
        } else {
            String::new()
        };
        let count_width = count.len();
        let field_width = self
            .inner_width
            .saturating_sub(label.len() + if count_width == 0 { 0 } else { count_width + 2 })
            .max(1);
        let editing = matches!(self.action, SessionAction::Browse);
        let text_width = field_width.saturating_sub(usize::from(editing)).max(1);
        let mut spans = vec![Span::styled(label, Style::new().fg(theme.muted))];
        if self.query.is_empty() {
            spans.push(Span::styled(
                truncate_display("Type to filter… · paste @session:ID", text_width),
                Style::new().fg(theme.muted).add_modifier(Modifier::ITALIC),
            ));
        } else {
            spans.push(Span::styled(
                tail_display(self.query, text_width),
                Style::new().fg(theme.text).add_modifier(Modifier::BOLD),
            ));
        }
        if editing {
            spans.push(Span::styled(
                "▏",
                Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
            ));
        }
        if !count.is_empty() {
            let used: usize = spans.iter().map(Span::width).sum();
            let padding = self.inner_width.saturating_sub(used + count_width);
            if padding > 0 {
                spans.push(Span::raw(" ".repeat(padding)));
            }
            spans.push(Span::styled(count, Style::new().fg(theme.muted)));
        }
        Line::from(spans)
    }

    /// Inline rename editor row: `rename  <draft with cursor>`.
    fn rename_line(&self, editor: &SessionTitleEditor) -> Line<'static> {
        let label = "rename  ";
        let field_width = self.inner_width.saturating_sub(label.len()).max(1);
        let mut spans = vec![Span::styled(label, Style::new().fg(self.theme.muted))];
        spans.extend(editor_spans(editor, field_width, self.theme));
        Line::from(spans)
    }

    /// Wrapped inline error (validation or persistence) with a two-cell
    /// indent; wrapped so the full message stays readable on narrow terminals.
    fn error_block(&self, message: &str) -> Vec<Line<'static>> {
        render_text_block(
            message,
            self.inner_width,
            Style::new()
                .fg(self.theme.error)
                .add_modifier(Modifier::BOLD),
            &[Span::raw("  ")],
        )
    }

    /// One session row: `marker [MODE] title · model · id8 · age · current`.
    /// Title is truncated so the richest meta suffix that shares the row with a
    /// readable title fits `inner_width`; narrower terminals shed the age/id
    /// first and then the model.
    fn row_line(
        &self,
        session: &opencode_storage::repository::SessionRecord,
        is_selected: bool,
    ) -> (Line<'static>, Option<usize>) {
        let theme = self.theme;
        let is_current = self.state.session_id == Some(session.id);
        let marker = match (is_selected, is_current) {
            (true, true) => "▸● ",
            (true, false) => "▸ ",
            (false, true) => "● ",
            (false, false) => "  ",
        };
        let marker_color = if is_current {
            theme.success
        } else {
            theme.accent
        };
        let mode_color = match session.mode {
            AgentMode::Build => theme.accent,
            AgentMode::Plan => theme.secondary,
            AgentMode::Explore => theme.explore,
        };
        let archived = self.state.session_is_archived(session.id);
        let badge = match (
            archived,
            self.state.session_pinned(session),
            self.inner_width,
        ) {
            (true, _, ..36) => "[archived] ".to_owned(),
            (true, _, _) => format!("[{}] [archived] ", session.mode.as_str().to_uppercase()),
            (_, true, ..36) => "[pinned] ".to_owned(),
            (_, true, _) => format!("[{}] [pinned] ", session.mode.as_str().to_uppercase()),
            _ => format!("[{}] ", session.mode.as_str().to_uppercase()),
        };
        let mut badge = badge;
        if self.inner_width >= 45 && self.action.is_browse() {
            if let Some(slot) = self.slots.iter().position(|&id| id == session.id) {
                badge.push_str(&format!("Alt+{} ", slot + 1));
            }
        }
        let prefix_width = Span::raw(format!("{marker}{badge}")).width();
        let mut available = self.inner_width.saturating_sub(prefix_width);
        let display_title: String = session_display_title(&session.title)
            .chars()
            .map(|ch| if ch.is_control() { ' ' } else { ch })
            .collect();
        let age = format_session_age(session.updated_at, self.now_ms);
        let id_short: String = session.id.to_string().chars().take(8).collect();
        let current_tag = if is_current { " · current" } else { "" };
        let full_meta = format!(" · {} · {id_short} · {age}{current_tag}", session.model_id);
        let short_meta = format!(" · {}{current_tag}", session.model_id);
        let title_width = Span::raw(display_title.as_str()).width();
        let min_title = 12usize;
        let status = self.status(session).map(|status| {
            // On a narrow screen put the compact signal in the marker's
            // trailing cell. Never displace a pin or cut a complete title
            // just to spell out the status.
            let short_width = Span::raw(short_meta.as_str()).width();
            let reserve = if title_width + short_width <= available {
                title_width + short_width
            } else if available > short_width + min_title {
                short_width + min_title
            } else {
                title_width.min(available)
            };
            let rich = status.label.len() + reserve <= available;
            let text = if rich {
                available -= status.label.len();
                format!("{} ", status.label.trim_start())
            } else {
                status.compact.to_owned()
            };
            (
                rich,
                Span::styled(
                    text,
                    Style::new().fg(status.color).add_modifier(Modifier::BOLD),
                ),
            )
        });
        let (title_text, meta) = if title_width + Span::raw(full_meta.as_str()).width() <= available
        {
            (display_title, full_meta)
        } else if title_width + Span::raw(short_meta.as_str()).width() <= available {
            (display_title, short_meta)
        } else {
            let short_width = Span::raw(short_meta.as_str()).width();
            if available > short_width + min_title {
                (
                    truncate_display(&display_title, available - short_width),
                    short_meta,
                )
            } else {
                (truncate_display(&display_title, available), String::new())
            }
        };
        // Bind hits to the complete visible label, excluding selection
        // padding. Dropping optional metadata cannot hide a clipped title.
        let complete = title_width + Span::raw(meta.as_str()).width() <= available;
        let marker_style = Style::new().fg(marker_color).add_modifier(Modifier::BOLD);
        let badge = Span::styled(
            badge,
            Style::new().fg(mode_color).add_modifier(Modifier::BOLD),
        );
        let mut spans = match status {
            Some((false, signal)) => vec![
                Span::styled(marker.strip_suffix(' ').unwrap_or(marker), marker_style),
                signal,
                badge,
            ],
            Some((true, signal)) => vec![Span::styled(marker, marker_style), badge, signal],
            None => vec![Span::styled(marker, marker_style), badge],
        };
        spans.push(Span::styled(
            title_text,
            Style::new().fg(theme.text).add_modifier(Modifier::BOLD),
        ));
        if !meta.is_empty() {
            spans.push(Span::styled(meta, Style::new().fg(theme.muted)));
        }
        let mut line = Line::from(spans);
        let hit = complete.then(|| line.width());
        if is_selected {
            let padding = self.inner_width.saturating_sub(line.width());
            if padding > 0 {
                line.spans.push(Span::styled(
                    " ".repeat(padding),
                    Style::new().bg(theme.selection_bg),
                ));
            }
            line.style = Style::new().bg(theme.selection_bg);
        }
        (line, hit)
    }

    // Only project an open, local, primary tab onto its own saved row.
    // A different owner can be imported under the same UUID.
    fn status(&self, session: &opencode_storage::repository::SessionRecord) -> Option<TabStatus> {
        let tab = self.state.tabs.find(session.id)?;
        if !self.action.is_browse()
            || session.parent_id.is_some()
            || !tab.owns(session)
            || self.state.session_is_archived(session.id)
            || session.workspace_path != opencode_core::normalize_path(&self.state.workspace_root)
        {
            return None;
        }
        let status = if self.state.session_id == Some(session.id) && self.state.busy {
            activity_status(Some(super::tabs::RunState::Running), None, self.theme)
        } else {
            tab_status(self.state, tab, self.theme)
        };
        (!status.label.is_empty()).then_some(status)
    }

    /// Lines above the session rows (filter, inline rename/delete prompt,
    /// errors, empty/no-results copy) and the line span that must stay visible
    /// when the modal is shorter than this block (scroll-to-focus).
    fn prefix_lines(&self, confirm: &mut Option<usize>) -> (Vec<Line<'static>>, (usize, usize)) {
        let theme = self.theme;
        let mut lines: Vec<Line<'static>> = Vec::new();
        // An F5 refresh can remove the last row while its rename editor
        // still owns the input. Keep the draft and conflict visible.
        if self.sessions.is_empty() && self.action.is_browse() {
            if let Some(message) = self.error {
                return (self.error_block(message), (0, 1));
            }
            lines.extend(render_text_block(
                "No saved sessions yet — press Ctrl+N to create one.",
                self.inner_width,
                Style::new().fg(theme.muted).add_modifier(Modifier::ITALIC),
                &[],
            ));
            let end = lines.len().max(1);
            return (lines, (0, end));
        }
        lines.push(self.filter_line());
        let mut focus: (usize, usize) = (0, 1);
        if let Some(error) = self.error {
            let start = lines.len();
            lines.extend(self.error_block(error));
            focus = (start.min(lines.len().saturating_sub(1)), lines.len());
        }
        match self.action {
            SessionAction::Browse => {
                if self.matches.is_empty() && !self.state.session_filter_rejected() {
                    let start = lines.len();
                    let query = truncate_display(self.query.trim(), 48);
                    let message =
                        format!("No sessions match “{query}”. Backspace edits the filter.");
                    lines.extend(render_text_block(
                        &message,
                        self.inner_width,
                        Style::new().fg(theme.muted).add_modifier(Modifier::ITALIC),
                        &[],
                    ));
                    focus = (start.min(lines.len().saturating_sub(1)), lines.len());
                }
            }
            SessionAction::Rename { editor, error, .. } => {
                let start = lines.len();
                lines.push(self.rename_line(editor));
                if let Some(message) = error {
                    lines.extend(self.error_block(message));
                }
                focus = (start, lines.len());
            }
            SessionAction::ConfirmDelete { session_id, error } => {
                let start = lines.len();
                let title = self
                    .sessions
                    .iter()
                    .find(|row| row.id == *session_id)
                    .map(|row| session_display_title(&row.title))
                    .unwrap_or_default()
                    .replace(char::is_control, " ");
                let subtree = session_subtree_ids(self.sessions, *session_id);
                let children = subtree.len().saturating_sub(1);
                let active = self
                    .state
                    .session_id
                    .is_some_and(|id| subtree.contains(&id));
                let warning = Style::new().fg(theme.warning).add_modifier(Modifier::BOLD);
                let width = self.inner_width;
                let summary = if children == 0 {
                    "Permanent deletion".to_owned()
                } else {
                    format!(
                        "Permanent (+{children} child{})",
                        if children == 1 { "" } else { "ren" }
                    )
                };
                lines.push(Line::styled(
                    truncate_display(&format!("Delete “{title}”?"), width),
                    warning,
                ));
                lines.push(Line::styled(truncate_display(&summary, width), warning));
                if let Some(message) = error {
                    lines.extend(self.error_block(message));
                } else if active && self.state.busy {
                    lines.extend(self.error_block("Turn running. Cancel before deleting."));
                } else {
                    *confirm = Some(lines.len());
                    lines.push(Line::styled(
                        "Enter / y confirm · Esc cancel",
                        Style::new().fg(theme.text),
                    ));
                }
                // Disambiguate long titles and duplicate display names.
                lines.push(Line::styled(session_id.to_string(), theme.muted_style()));
                lines.extend(render_text_block(
                    "Removes local history, snapshots and saved agent choices. Stops session shells.\nWorkspace files stay intact.",
                    width, Style::new().fg(theme.muted), &[],
                ));
                if active && !self.state.busy {
                    lines.extend(render_text_block(
                        "Opens the newest remaining workspace session or starts a fresh one.",
                        width,
                        Style::new().fg(theme.secondary),
                        &[],
                    ));
                }
                focus = (start, lines.len());
            }
        }
        let last = lines.len().saturating_sub(1);
        focus.0 = focus.0.min(last);
        focus.1 = focus.1.max(focus.0 + 1).min(lines.len());
        (lines, focus)
    }
}

/// Fit the newest complete graphemes after an ellipsis. Measure the
/// same clusters that the terminal paints, without retaining hidden text.
fn tail_display(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    let span = Span::raw(text);
    if span.width() <= max {
        return text.to_owned();
    }
    let mut out = String::from("…");
    if max == 1 {
        return out;
    }
    let mut remaining = span
        .styled_graphemes(Style::new())
        .map(|g| Span::raw(g.symbol).width())
        .sum::<usize>();
    for cluster in span.styled_graphemes(Style::new()) {
        let width = Span::raw(cluster.symbol).width();
        if remaining < max && (width != 0 || out != "…") {
            out.push_str(cluster.symbol);
        }
        remaining -= width;
    }
    out
}

/// Render the inline title editor with a visible `▏` cursor cell. Text before
/// the cursor keeps its tail (with a leading `…` when long) so typing at the
/// end of a long title never hides the cursor; text after it is truncated
/// with a trailing `…` when it does not fit.
fn editor_spans(
    editor: &SessionTitleEditor,
    max_width: usize,
    theme: &Theme,
) -> Vec<Span<'static>> {
    let chars = editor.chars();
    let cursor = editor.cursor().min(chars.len());
    let cursor_span = Span::styled(
        "▏",
        Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
    );
    let text_style = Style::new().fg(theme.text).add_modifier(Modifier::BOLD);
    if max_width <= 1 {
        return vec![cursor_span];
    }
    let budget = max_width - 1;
    let before = tail_display(&chars[..cursor].iter().collect::<String>(), budget);
    let remaining = budget.saturating_sub(Span::raw(&before).width());
    let after = truncate_display(&chars[cursor..].iter().collect::<String>(), remaining);
    vec![
        Span::styled(before, text_style),
        cursor_span,
        Span::styled(after, text_style),
    ]
}

fn render_session_picker(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &Theme,
    delete_visible: &mut bool,
    picker: &mut Option<Box<tab_picker::Frame>>,
) -> Option<uuid::Uuid> {
    if area.width < 20 || area.height < 5 {
        return None;
    }
    let Overlay::Sessions {
        sessions,
        query,
        selected,
        action,
        matches,
        error,
        ..
    } = &state.overlay
    else {
        return None;
    };
    let width = area.width.saturating_sub(2).clamp(24, 92).min(area.width);
    let inner_width = usize::from(width.saturating_sub(2)).max(1);
    let now_ms = opencode_core::now_millis();
    let view = SessionPickerView {
        slots: state.pin_slots(),
        state,
        sessions,
        query,
        action,
        error: error.as_deref(),
        matches,
        inner_width,
        now_ms,
        theme,
    };
    let mut confirm = None;
    let (mut content, focus) = view.prefix_lines(&mut confirm);
    let mut shown = None;
    let reviewed = state
        .local_scope
        .as_ref()
        .filter(|view| Some(view.session) == state.session_id && state.can_change_session_scope())
        .and_then(|_| state.selected_session_record());
    if let Some(session) = reviewed {
        if inner_width >= 36 {
            content.push(Line::styled(session.id.to_string(), theme.muted_style()));
        } else {
            content.push(Line::styled(
                truncate_display("Widen for chat ID", inner_width),
                theme.muted_style(),
            ));
        }
    }
    let max_height = area.height.saturating_sub(2).max(4).min(area.height);
    let max_inner = usize::from(max_height.saturating_sub(2));
    // The height is capped by the terminal, so only lay out as many filtered
    // rows as fit below the prefix; the selected row scrolls into that window.
    let list_capacity = max_inner.saturating_sub(content.len());
    let selected = (*selected).min(matches.len().saturating_sub(1));
    let visible_rows = matches.len().min(list_capacity);
    let mut rows = Vec::new();
    if visible_rows > 0 {
        let window = visible_window(selected, matches.len(), visible_rows);
        // Include the full filter, cursor, separators and widest count.
        if inner_width >= 36
            && Span::raw(query.as_str()).width()
                + 11
                + format!("{} of {}", matches.len(), sessions.len()).len()
                <= inner_width
        {
            *picker = tab_picker::Frame::capture(
                state,
                frame.area().as_size(),
                window..window + visible_rows,
            );
        }
        for position in window..(window + visible_rows).min(matches.len()) {
            if let Some(session) = matches.get(position).and_then(|&index| sessions.get(index)) {
                if position == selected
                    && (((state.paging_chats
                        || inner_width >= 36 && state.keymap.custom_picker_submit())
                        && state.local_scope.is_none())
                        || (inner_width >= 36 && reviewed.is_some_and(|row| row.id == session.id)))
                {
                    shown = Some(session.id);
                }
                let (line, hit) = view.row_line(session, position == selected);
                if let Some(width) =
                    hit.filter(|_| picker.is_some() && session_pointer::eligible(state, session))
                {
                    rows.push((session.id, content.len(), width));
                }
                content.push(line);
            }
        }
    }
    let content_len = content.len();
    let focus_start = focus.0.min(content_len.saturating_sub(1));
    let focus_end = focus.1.max(focus_start + 1).min(content_len);
    let desired = u16::try_from(content_len + 2).unwrap_or(u16::MAX);
    let height = desired.min(max_height).max(4.min(area.height));
    let inner_height = usize::from(height.saturating_sub(2)).max(1);
    // Scroll-to-focus on short/narrow screens: keep the inline editor, delete
    // prompt or inline error visible even when wrapped copy fills the modal.
    let mut offset = focus_end.saturating_sub(inner_height);
    if focus_start < offset {
        offset = focus_start;
    }
    offset = offset.min(content_len.saturating_sub(inner_height));
    if let Some(index) = confirm {
        *delete_visible = offset <= focus_start
            && offset + inner_height >= focus_end
            && content[focus_start..focus_end]
                .iter()
                .all(|line| line.width() <= inner_width);
        if !*delete_visible {
            let hint = if inner_width < 22 {
                "Resize · Esc"
            } else if inner_width < 36 {
                "Resize for Enter · Esc"
            } else {
                "Enlarge to enable Enter · Esc cancel"
            };
            content[index] = Line::styled(
                truncate_display(hint, inner_width),
                Style::new().fg(theme.warning),
            );
        }
    }
    let more_above = offset > 0;
    let more_below = offset + inner_height < content_len;
    if more_above || more_below {
        *picker = None;
    }
    let mut title = match action {
        SessionAction::Rename { .. } => "sessions · rename".to_owned(),
        SessionAction::ConfirmDelete { .. } => "sessions · delete".to_owned(),
        SessionAction::Browse if state.session_filter_rejected() => {
            "sessions · edit filter".to_owned()
        }
        SessionAction::Browse => {
            let total = sessions.len();
            let shown = matches.len();
            if query.trim().is_empty() {
                let order = if matches
                    .first()
                    .and_then(|&i| sessions.get(i))
                    .is_some_and(|row| state.session_pinned(row))
                {
                    "pinned first"
                } else {
                    "newest first"
                };
                format!(
                    "sessions · {order} · {total} session{}",
                    if total == 1 { "" } else { "s" }
                )
            } else {
                format!(
                    "sessions · {shown} of {total} match{}",
                    if shown == 1 { "" } else { "es" }
                )
            }
        }
    };
    match (more_above, more_below) {
        (true, true) => title.push_str(" · ▲▼"),
        (true, false) => title.push_str(" · ▲"),
        (false, true) => title.push_str(" · ▼"),
        (false, false) => {}
    }
    // Keep the pin and archive controls visible in the footer. The title
    // can carry the reset hint when there is space after the match count.
    if state.can_clear_session_filter() {
        let room = inner_width.saturating_sub(Span::raw(title.as_str()).width() + 2);
        if let Some(hint) = [" · Ctrl+U clear filter", " · Ctrl+U"]
            .into_iter()
            .find(|hint| Span::raw(*hint).width() <= room)
        {
            title.push_str(hint);
        }
    }
    let rect = centered_rect(area, width, height);
    frame.render_widget(Clear, rect);
    let block = modal_block(title, theme.accent, theme);
    let inner = block.inner(rect);
    if let Some(picker) = picker {
        for (id, line, width) in rows {
            picker.add_row(id, inner, line, width);
        }
    }
    frame.render_widget(block, rect);
    if inner.height == 0 || inner.width == 0 {
        return None;
    }
    let visible: Vec<Line<'static>> = content
        .into_iter()
        .skip(offset)
        .take(usize::from(inner.height))
        .collect();
    frame.render_widget(Paragraph::new(Text::from(visible)), inner);
    shown.filter(|_| offset == 0 && !more_below)
}

/// T98: `/agent` primary-agent picker. Rows are the default Build agent plus
/// loaded custom primary agents (`mode: primary` / `mode: all`); each row
/// shows the selection/current marker, effective model, description and
/// tool-policy summary.
fn render_agent_picker(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    selected: usize,
    theme: &Theme,
) -> Option<Box<super::app::agent_pointer::Frame>> {
    let mut notice = |text: &str| {
        let rect = centered_rect(area, 60, 1);
        frame.render_widget(Clear, rect);
        frame.render_widget(
            Paragraph::new(truncate_display(text, usize::from(rect.width)))
                .style(Style::new().fg(theme.warning)),
            rect,
        );
    };
    if area.width < 30 || area.height < 7 {
        notice("Enlarge · Esc cancel");
        return None;
    }
    let Some(menu) = state.current_agent_menu() else {
        if state.prompt_available() {
            notice("The chat or agents changed. Esc to close.");
        }
        return None;
    };
    let rows = &menu.rows;
    let count = rows.len().max(1);
    let only_build = area.height >= 8
        && !state
            .agents
            .iter()
            .any(|row| row.id != "build" && state.agent_labels.selectable(row));
    let extra_hint = usize::from(only_build);
    let selected_width = rows
        .get(selected)
        .and_then(|&index| state.agents.get(index))
        .map_or(0, |row| Span::raw(&row.id).width().saturating_add(4));
    let width = area
        .width
        .saturating_sub(8)
        .clamp(46, 96)
        .max(u16::try_from(selected_width).unwrap_or(u16::MAX))
        .min(area.width);
    let max_height = area.height.saturating_sub(2).max(4);
    let desired = u16::try_from(count * 2 + extra_hint + 3).unwrap_or(u16::MAX);
    let height = desired.min(max_height).max(4);
    let rect = centered_rect(area, width, height);
    frame.render_widget(Clear, rect);
    let current = format!(
        "agent · current {}",
        state.agent_labels.name(state.active_agent_label())
    );
    let block = modal_frame(theme.accent, theme);
    let inner = block.inner(rect);
    let inner_width = usize::from(inner.width);
    let inner_height = usize::from(inner.height);
    let visible_rows = (inner_height.saturating_sub(1 + extra_hint) / 2).max(1);
    let complete = rows
        .get(selected)
        .and_then(|&index| state.agents.get(index))
        .is_some_and(|agent| Span::raw(&agent.id).width() + 2 <= inner_width);
    // Keep the current profile ahead of the live field on a wide terminal.
    // On smaller screens use the reserved hint row for the current profile.
    let prefix = format!("◆ {current}   ");
    let inline = Span::raw(&prefix).width() + Span::raw("▌Search agents").width() <= inner_width;
    let prefix = if inline { prefix } else { "◆ ".to_owned() };
    let field_width = inner_width.saturating_sub(Span::raw(&prefix).width());
    let field = if menu.invalid || menu.query.is_empty() {
        let compact = state
            .picker_submit_hint()
            .map(|key| format!("▌Search agents · ↑↓ {key} Esc"))
            .unwrap_or_else(|| "▌Search agents · ↑↓ Esc".to_owned());
        if !inline && Span::raw(&compact).width() <= field_width {
            compact
        } else {
            "▌Search agents".to_owned()
        }
    } else {
        let query = palette::near_caret(&menu.query, field_width.saturating_sub(3), true);
        format!("› {query}▌")
    };
    let block = block.title(Line::from(vec![
        Span::styled(
            prefix,
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ),
        Span::styled(field, Style::new().fg(theme.accent_soft)),
    ]));
    let (hint, color) = if menu.invalid {
        (
            "Use one line up to 128 characters. Ctrl+U clears.".to_owned(),
            theme.warning,
        )
    } else if !complete && !rows.is_empty() {
        ("Widen to see the full agent ID.".to_owned(), theme.warning)
    } else if !inline {
        (current, theme.accent)
    } else {
        (
            "Filter by name, description, model or tools".to_owned(),
            theme.accent,
        )
    };
    let mut lines = vec![Line::styled(
        truncate_display(&hint, inner_width),
        Style::new().fg(color),
    )];
    if rows.is_empty() {
        lines.push(Line::styled(
            "No matching primary agents",
            theme.muted_style(),
        ));
    }
    let window = visible_window(selected, count, visible_rows);
    let current_id = state.active_agent.as_deref().unwrap_or("build");
    let mut new_chat = false;
    let mut painted = Vec::new();
    for (position, &agent_index) in rows.iter().enumerate().skip(window).take(visible_rows) {
        let agent = state.agents.get(agent_index)?;
        let [id, description, model, tools] = agent.picker_fields(&state.agent_labels)?;
        let is_selected = position == selected;
        let is_current = id == current_id;
        let marker = if is_selected {
            "▸ "
        } else if is_current {
            "● "
        } else {
            "  "
        };
        let mut first = vec![
            Span::styled(
                marker,
                Style::new()
                    .fg(if is_current {
                        theme.success
                    } else {
                        theme.accent
                    })
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    "{:<14}",
                    truncate_display(id, inner_width.saturating_sub(2))
                ),
                Style::new().fg(theme.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  model: {model}"),
                Style::new().fg(theme.secondary),
            ),
        ];
        if is_selected {
            // Do not advertise or authorize a fresh chat with a clipped
            // agent/model pair, hidden policy, or unattended approval.
            new_chat = complete
                && !state.keymap.agent_ctrl_n_moves()
                && !menu.invalid
                && !state.auto_approve
                && state.tabs.running.is_empty()
                && model == agent.model
                && tools == agent.tools
                && first.iter().map(Span::width).sum::<usize>() <= inner_width;
        }
        if is_current {
            first.push(Span::styled("  ● current", Style::new().fg(theme.success)));
        }
        let mut line = Line::from(first);
        let detail = format!("{description}  ·  tools: {tools}");
        let visible = state.view.mouse_capture
            && !menu.invalid
            && lines.len() + 2 <= inner_height
            && line.width() <= inner_width
            && Span::raw(&detail).width() + 2 <= inner_width
            && Span::raw(id).width() + 2 <= inner_width
            && description == agent.description
            && model == agent.model
            && tools == agent.tools;
        painted.push(visible.then(|| agent.clone()));
        if is_selected {
            if visible
                && inline
                && new_chat
                && menu
                    .pointer
                    .armed(frame.area().as_size(), state.mini_replay, selected)
            {
                lines[0] = Line::styled(
                    state
                        .picker_submit_hint()
                        .map(|key| format!("{key} or click again to switch"))
                        .filter(|label| Span::raw(label).width() <= inner_width)
                        .unwrap_or_else(|| "Click again to switch".to_owned()),
                    Style::new().fg(theme.accent_soft),
                );
            }
            let padding = inner_width.saturating_sub(line.width());
            if padding > 0 {
                line.spans.push(Span::styled(
                    " ".repeat(padding),
                    Style::new().bg(theme.selection_bg),
                ));
            }
            line.style = Style::new().bg(theme.selection_bg);
        }
        lines.push(line);

        let mut second = Line::from(vec![
            Span::styled("  ", Style::new()),
            Span::styled(
                truncate_display(&detail, inner_width.saturating_sub(2)),
                Style::new().fg(theme.muted),
            ),
        ]);
        if is_selected {
            let padding = inner_width.saturating_sub(second.width());
            if padding > 0 {
                second.spans.push(Span::styled(
                    " ".repeat(padding),
                    Style::new().bg(theme.selection_bg),
                ));
            }
            second.style = Style::new().bg(theme.selection_bg);
        }
        lines.push(second);
    }
    if only_build {
        lines.push(Line::from(Span::styled(
            truncate_display(
                "No custom primary agents loaded — add .opencode/agents/<name>.md with mode: primary",
                inner_width,
            ),
            Style::new().fg(theme.muted).add_modifier(Modifier::ITALIC),
        )));
    }
    let block = if new_chat {
        block.title_bottom(Line::styled(" Ctrl+N new chat here ", theme.keycap()))
    } else {
        block
    };
    frame.render_widget(block, rect);
    frame.render_widget(Paragraph::new(Text::from(lines)), inner);
    (complete && !menu.invalid).then(|| {
        Box::new(super::app::agent_pointer::Frame {
            screen: frame.area().as_size(),
            mini: state.mini_replay,
            page: visible_rows,
            new_chat,
            area: Rect::new(
                inner.x,
                inner.y + 1,
                inner.width,
                inner.height.saturating_sub(1),
            ),
            start: window,
            selected,
            rows: painted,
        })
    })
}

fn render_stash(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    selected: usize,
    deleting: bool,
    theme: &Theme,
    list: &mut Option<Box<super::app::draft_pointer::Frame>>,
) -> bool {
    if state.memory_filter().active() {
        if state.draft_picker_blurred() {
            return false;
        }
        return stash::draw_memory_search(frame, area, state, selected, theme, list);
    }
    let count = state.stash_len();
    let rect = centered_rect(
        area,
        area.width.saturating_sub(2).min(92),
        (count as u16 + 3).clamp(4, 16),
    );
    if (deleting || state.paging_stash()) && (rect.width < 42 || rect.height < 4) {
        frame.render_widget(Clear, rect);
        frame.render_widget(
            Paragraph::new(if deleting {
                "Enlarge to review removal · Esc cancel"
            } else {
                "Enlarge to review draft · Esc close"
            })
            .wrap(ratatui::widgets::Wrap { trim: true })
            .style(theme.muted_style()),
            rect,
        );
        return false;
    }
    let title = if deleting {
        stash::memory_removal_title(state)
    } else if state.has_files() || !state.composer.is_empty() {
        "Memory · stash your current draft before restoring".to_owned()
    } else {
        format!("Memory · {count} · newest first · cleared on exit")
    };
    let block = modal_block(
        title,
        if deleting {
            theme.warning
        } else {
            theme.accent
        },
        theme,
    );
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    let height = usize::from(inner.height).saturating_sub(1);
    let start = visible_window(selected, count, height);
    let now = opencode_core::now_millis();
    let mut lines = Vec::new();
    let mut visible = false;
    let mut indices = Vec::new();
    for index in start..count.min(start + height) {
        if let Some(preview) = state.stash_preview(index, now) {
            indices.push(index);
            visible |= index == selected;
            let (marker, style) = if index == selected {
                (
                    "›",
                    Style::new()
                        .fg(if deleting {
                            theme.warning
                        } else {
                            theme.accent
                        })
                        .bg(theme.selection_bg),
                )
            } else {
                (" ", Style::new().fg(theme.text))
            };
            let row = truncate_display(&format!("{marker} {preview}"), usize::from(inner.width));
            lines.push(Line::styled(row, style));
        }
    }
    if count == 0 {
        lines.push(Line::styled(
            if state.keymap.stash_on_f9() {
                "No drafts in memory. Esc then F9 to stash."
            } else {
                "No drafts in memory. Esc then Ctrl+P · Stash prompt."
            },
            theme.muted_style(),
        ));
    }
    if !deleting {
        let hints = if count == 0 {
            "Tab Saved drafts · / Find"
        } else if state.memory_only_draft(selected) {
            "Memory only · Tab Saved drafts · / Find"
        } else if state.offer_memory_read(selected, area) {
            "Right Read · Tab Saved drafts · S Review saving a copy · / Find"
        } else {
            "Tab Saved drafts · S Review saving a copy · / Find"
        };
        lines.push(Line::styled(
            truncate_display(hints, usize::from(inner.width)),
            theme.muted_style(),
        ));
    }
    if visible && !deleting {
        *list = super::app::draft_pointer::Frame::capture(
            state,
            frame.area().as_size(),
            inner,
            &indices,
            &lines,
        );
    }
    frame.render_widget(Paragraph::new(lines), inner);
    visible && !state.draft_picker_blurred()
}

fn render_view(frame: &mut Frame, area: Rect, state: &AppState, selected: usize, theme: &Theme) {
    let rect = centered_rect(
        area,
        area.width.saturating_sub(2).min(66),
        area.height
            .saturating_sub(2)
            .min(Setting::ALL.len() as u16 + 5),
    );
    let block = modal_block(
        "Transcript display · F3 · / Search".to_owned(),
        theme.accent,
        theme,
    );
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    let width = usize::from(inner.width);
    let height = usize::from(inner.height);
    let with_hint = height >= 6;
    let rows = if with_hint { height - 3 } else { height };
    let start = visible_window(selected, Setting::ALL.len(), rows);
    let labels = super::display::settings::Labels::new(state);
    let mut lines = Vec::new();
    for (index, option) in Setting::ALL.into_iter().enumerate().skip(start).take(rows) {
        lines.push(settings::row(
            option,
            index == selected,
            state.view,
            &labels,
            width,
            theme,
        ));
    }
    if with_hint {
        if let Some(option) = Setting::ALL.get(selected) {
            lines.push(Line::default());
            let mut hint = std::borrow::Cow::Borrowed(labels.hint(*option, state.view));
            if *option == Setting::FoldPrompts {
                let key = state.fold_key("Ctrl+X J");
                if !key.is_empty() {
                    hint = std::borrow::Cow::Owned(format!("{key} opens one. {hint}"));
                }
            }
            lines.extend(render_text_block(
                &hint,
                width,
                theme.muted_style(),
                &[Span::raw("  ")],
            ));
        }
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

fn tab_strip_visible(area: Rect, state: &AppState) -> bool {
    state.view.tabs_visible(state.tabs.open.len())
        && state.mini_replay.is_none()
        && area.height >= 12
        && area.width >= 30
}

fn vertical_tab_width(area: Rect, state: &AppState) -> (u16, u16) {
    if area.height < 6 {
        return (0, 0);
    }
    let available = Rect {
        width: sidebar::content_width(area, state),
        ..area
    };
    // Keep at least 64 text columns after the optional scrollbar. A
    // narrower space uses the existing horizontal strip with no lost tabs.
    let limit = transcript_content(available, state)
        .width
        .saturating_sub(WIDE_TRANSCRIPT)
        .min(super::display::TAB_WIDTH_MAX);
    let minimum = tab_strip::Projection::minimum(state.tabs.open.len());
    let width = match state.view.tab_width {
        0 if limit >= 24 => limit.min(42),
        0 => 0,
        width if limit >= minimum => width.clamp(minimum, limit),
        _ => 0,
    };
    (width, limit)
}

// One status across the row, compact rail and picker. Pending work
// takes priority over unread activity, with marks distinct even without color.
struct TabStatus {
    spinner: Option<&'static str>,
    marker: &'static str,
    compact: &'static str,
    label: &'static str,
    color: Color,
}

fn tab_status(state: &AppState, tab: &super::tabs::Tab, theme: &Theme) -> TabStatus {
    let running = state
        .tabs
        .running
        .get(&tab.id)
        .map(|activity| activity.state);
    let mut status = activity_status(running, tab.unread_kind, theme);
    if running == Some(super::tabs::RunState::Running) && state.animate_tabs() {
        status.spinner = Some(SPINNER[(state.tabs.spinner.frame % SPINNER.len() as u64) as usize]);
    }
    status
}

fn activity_status(
    running: Option<super::tabs::RunState>,
    unread: Option<super::tabs::Unread>,
    theme: &Theme,
) -> TabStatus {
    use super::tabs::{RunState, Unread};
    let (marker, compact, label, color) = match (running, unread) {
        (Some(RunState::Permission), _) => (" !", "!", " [permission]", theme.warning),
        (Some(RunState::Question), _) => (" ?", "?", " [question]", theme.warning),
        (Some(RunState::Input), _) => (" ?", "?", " [needs input]", theme.warning),
        (Some(RunState::Running), _) => (" …", "~", " [running]", theme.muted),
        (None, Some(Unread::Failed)) => ("×", "×", " [failed]", theme.error),
        (None, Some(Unread::Activity)) => ("●", "●", " [unread]", theme.secondary),
        (None, None) => ("", "", "", theme.muted),
    };
    TabStatus {
        spinner: None,
        marker,
        compact,
        label,
        color,
    }
}

fn tab_prefix(index: usize, tab: &super::tabs::Tab, draft: bool, status: &TabStatus) -> String {
    let draft = if draft { "*" } else { "" };
    let worker = if tab.parent.is_some() { "↳ " } else { "" };
    let (marker, spinner) = status
        .spinner
        .map_or((status.marker, ""), |glyph| (" ", glyph));
    format!(" {}{draft}{marker}{spinner} {worker}", index + 1)
}

fn tab_label(
    state: &AppState,
    theme: &Theme,
    index: usize,
    tab: &super::tabs::Tab,
    slot: usize,
    interactive: bool,
    compact: bool,
) -> (Span<'static>, bool, bool) {
    let selected = Some(tab.id) == state.session_id;
    let status = tab_status(state, tab, theme);
    let color = if selected { theme.accent } else { status.color };
    let mut style = Style::new().fg(color);
    if selected {
        style = style.bg(theme.selection_bg).add_modifier(Modifier::BOLD);
    }
    let draft = state.tab_has_draft(tab.id);
    let mut overflow = false;
    let clipped = if compact {
        // Preserve tab identity and the most urgent indicator in four
        // cells, even without color, mouse capture or enhanced key events.
        let marker = if selected { ">" } else { " " };
        let activity = match status.spinner.unwrap_or(status.compact) {
            "" if draft => "*",
            "" if tab.parent.is_some() => "^",
            marker => marker,
        };
        format!("{marker}{}{activity}", index + 1)
    } else {
        let mut title = tab_prefix(index, tab, draft, &status);
        title.push_str(&tab.title);
        let label = truncate_display(&title, slot.saturating_sub(1));
        overflow = label != title;
        label
    };
    let pad = slot.saturating_sub(Span::raw(&clipped).width());
    let label = format!("{clipped}{}", " ".repeat(pad));
    if interactive && state.tab_pointer.highlighted(tab.id) {
        if status.marker.is_empty() {
            style = style.fg(theme.accent);
        }
        style = style.add_modifier(Modifier::UNDERLINED);
    }
    (
        Span::styled(label, style),
        overflow,
        status.spinner.is_some(),
    )
}

// Use only the authorized title and generic activity already available in
// the picker. No prompt, path, history or extra metadata lookup on draw.
fn draw_compact_preview(frame: &mut Frame, state: &AppState) -> Option<Rect> {
    let (index, mut area) = state.tab_pointer.compact_target(state)?;
    let tab = state.tabs.open.get(index)?;
    let theme = Theme::default();
    let status = tab_status(state, tab, &theme);
    let activity = if !status.label.is_empty() {
        status.label.trim_matches([' ', '[', ']'])
    } else if state.session_id == Some(tab.id) {
        if state.busy {
            "current · running"
        } else {
            "current"
        }
    } else {
        "open"
    };
    let detail = format!("Tab {} · {activity}", index + 1);
    let title = Span::raw(&tab.title);
    let room = usize::from(area.width - 4);
    let mut label = String::new();
    if title.width() <= room {
        label.push_str(&tab.title);
    } else {
        let mut remaining = room - 1;
        for part in title.styled_graphemes(Style::new()) {
            let Some(left) = remaining.checked_sub(Span::raw(part.symbol).width()) else {
                break;
            };
            label.push_str(part.symbol);
            remaining = left;
        }
        label.push('…');
    }
    let width = Span::raw(&label).width().max(Span::raw(&detail).width());
    area.width = u16::try_from(width + 4).ok()?.min(area.width);
    let block = Block::bordered()
        .border_style(Style::new().fg(theme.accent))
        .style(Style::new().bg(theme.surface));
    let rows = vec![
        Line::styled(
            format!(" {label}"),
            Style::new().fg(theme.text).add_modifier(Modifier::BOLD),
        ),
        Line::styled(format!(" {detail}"), Style::new().fg(status.color)),
    ];
    frame.render_widget(Clear, area);
    frame.render_widget(Paragraph::new(rows).block(block), area);
    Some(area)
}

const MARQUEE_GAP: &str = " · ";

pub(super) fn tab_marquee_cycle(title: &str) -> usize {
    Span::raw(title).styled_graphemes(Style::default()).count() + MARQUEE_GAP.chars().count()
}

// The number, status and trailing close cell never scroll. Skip whole
// graphemes and pad a partial wide cell instead of splitting it.
fn tab_marquee_label(mut label: String, title: &str, offset: usize, slot: usize) -> Option<String> {
    let mut remaining = slot.checked_sub(1 + Span::raw(&label).width())?;
    let title = Span::raw(title);
    let gap = Span::raw(MARQUEE_GAP);
    let parts = title
        .styled_graphemes(Style::default())
        .chain(gap.styled_graphemes(Style::default()))
        .chain(title.styled_graphemes(Style::default()));
    for part in parts.skip(offset) {
        let width = Span::raw(part.symbol).width();
        if width == 0 {
            return None;
        }
        if width > remaining {
            break;
        }
        label.push_str(part.symbol);
        remaining -= width;
    }
    label.push_str(&" ".repeat(remaining + 1));
    (Span::raw(&label).width() == slot).then_some(label)
}

// A title can exceed the entire terminal. Retain its distinguishing
// suffix and whole graphemes without starting an animation or a new row.
fn preview_label(title: &str, room: usize) -> String {
    let span = Span::raw(title);
    let width: usize = span
        .styled_graphemes(Style::new())
        .map(|part| Span::raw(part.symbol).width())
        .sum();
    if width <= room {
        return title.to_owned();
    }
    let mut label = String::new();
    let mut at = 0;
    let mut skipped = false;
    for part in span.styled_graphemes(Style::new()) {
        let end = at + Span::raw(part.symbol).width();
        if end <= room / 2 || width - at < room - room / 2 {
            label.push_str(part.symbol);
        } else if !skipped {
            label.push('…');
            skipped = true;
        }
        at = end;
    }
    label
}

fn append_tab_search(
    line: &mut Vec<Span<'static>>,
    map: Option<&mut tab_strip::Projection>,
    theme: &Theme,
) {
    let used = line.iter().map(Span::width).sum();
    if let Some(label) = map.and_then(|map| map.search_button(used)) {
        line.push(Span::raw(" "));
        line.push(Span::styled(label, theme.keycap()));
    }
}

fn render_tab_column(
    frame: &mut Frame,
    area: Rect,
    width_limit: u16,
    state: &AppState,
    theme: &Theme,
    interactive: bool,
    animated_tabs: &mut bool,
) -> Option<tab_strip::Projection> {
    let tabs = &state.tabs.open;
    let active = tabs
        .iter()
        .position(|tab| Some(tab.id) == state.session_id)?;
    let compact = area.width < super::display::TAB_WIDTH_NAMES;
    let mut block = Block::new()
        .borders(Borders::RIGHT)
        .border_style(Style::new().fg(theme.border))
        .style(Style::new().bg(theme.surface));
    let inner = block.inner(area);
    let mut map = if interactive {
        tab_strip::Projection::new(inner, frame.area(), width_limit, state)
    } else {
        None
    };
    let width = usize::from(inner.width);
    let height = usize::from(inner.height);
    let overflow = tabs.len() > height.saturating_sub(1);
    let count = tabs
        .len()
        .min(height.saturating_sub(1 + usize::from(overflow)));
    let start = map
        .as_ref()
        .and_then(|map| state.tab_pointer.start(map, state, count))
        .unwrap_or_else(|| active.saturating_sub(count / 2).min(tabs.len() - count));
    let mut header = if compact {
        "Tabs".to_owned()
    } else if width < 18 {
        format!("Tabs {}", tabs.len())
    } else {
        format!(" Open tabs · {}", tabs.len())
    };
    if start > 0 {
        if compact {
            header = format!("↑{start}");
        } else {
            header.push_str(&format!("  ↑{start}"));
        }
    }
    let mut heading = vec![Span::styled(
        header,
        Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
    )];
    if !compact {
        append_tab_search(&mut heading, map.as_mut(), theme);
    }
    let mut lines = vec![Line::from(heading)];
    for (index, tab) in tabs.iter().enumerate().skip(start).take(count) {
        let (span, clipped, animated) =
            tab_label(state, theme, index, tab, width, map.is_some(), compact);
        *animated_tabs |= animated;
        if let Some(map) = &mut map {
            map.add(index, tab, 0, lines.len(), span.width(), clipped);
        }
        lines.push(Line::from(span));
    }
    if overflow {
        let below = tabs.len() - start - count;
        let more = if below == 0 {
            String::new()
        } else {
            format!("↓{below}  ")
        };
        let browse = state.short_hint("session.tab.list", "Ctrl+X T", "/tabs");
        let footer = if compact && below != 0 {
            more
        } else if width < 10 {
            if browse == "Ctrl+X T" {
                "^X T".to_owned()
            } else if browse.len() <= width {
                browse
            } else {
                "/tabs".to_owned()
            }
        } else if map.is_some() && width >= more.chars().count() + browse.len() + 19 {
            format!(" {more}{browse} all tabs · Wheel")
        } else {
            format!(" {more}{browse} all tabs")
        };
        lines.push(Line::styled(footer, theme.muted_style()));
    }
    if let Some(text) = map.as_mut().and_then(|map| map.add_button(0, lines.len())) {
        lines.push(Line::styled(text, theme.keycap()));
    }
    if let Some(proposed) = map.as_ref().and_then(|map| state.tab_pointer.preview(map)) {
        let style = Style::new().fg(theme.accent).add_modifier(Modifier::BOLD);
        let text = if compact {
            format!("↔{proposed}")
        } else {
            format!("↔ {proposed} cols")
        };
        lines[0] = Line::styled(text, style);
        block = block.border_style(style);
    }
    if let Some(map) = &map {
        // Only after completing the map can we match this frame to the
        // reviewed source. Keep the original cells and styling for input.
        if let Some((index, offset)) = state.tab_pointer.scrolling(map, state) {
            let tab = &tabs[index];
            let prefix = tab_prefix(
                index,
                tab,
                state.tab_has_draft(tab.id),
                &tab_status(state, tab, theme),
            );
            if let Some(label) = tab_marquee_label(prefix, &tab.title, offset, width) {
                lines[1 + index - start].spans[0].content = label.into();
            }
        }
        state
            .tab_pointer
            .preview_order(map, &mut lines[1..1 + count]);
    }
    frame.render_widget(Paragraph::new(lines).block(block), area);
    map
}

fn render_tab_strip(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &Theme,
    interactive: bool,
    animated_tabs: &mut bool,
) -> Option<tab_strip::Projection> {
    let tabs = &state.tabs.open;
    let active = tabs
        .iter()
        .position(|tab| Some(tab.id) == state.session_id)?;
    let mut map = if interactive {
        tab_strip::Projection::new(area, frame.area(), 0, state)
    } else {
        None
    };
    let width = usize::from(area.width);
    let cap = (width / 22).max(1);
    let edge = if tabs.len() > cap {
        tabs.len().to_string().len() + 2
    } else {
        0
    };
    let count = tabs.len().min((width.saturating_sub(edge * 2) / 20).max(1));
    let start = map
        .as_ref()
        .and_then(|map| state.tab_pointer.start(map, state, count))
        .unwrap_or_else(|| visible_window(active, tabs.len(), count));
    let slot = (width.saturating_sub(edge * 2) / count).min(32);
    let mut line = Vec::new();
    let edge_style = if map.is_some() {
        theme.keycap()
    } else {
        theme.muted_style()
    };
    if start > 0 {
        let arrow = Span::styled(format!("‹{start}"), edge_style);
        if let Some(map) = &mut map {
            map.overflow(0, arrow.width(), true);
        }
        line.push(arrow);
        line.push(Span::raw(" "));
    }
    let first = line.len();
    let mut column = line.iter().map(Span::width).sum::<usize>();
    for (offset, tab) in tabs.iter().skip(start).take(count).enumerate() {
        let index = start + offset;
        let (span, clipped, animated) =
            tab_label(state, theme, index, tab, slot, map.is_some(), false);
        *animated_tabs |= animated;
        if let Some(map) = &mut map {
            map.add(index, tab, column, 0, span.width(), clipped);
        }
        column += span.width();
        line.push(span);
    }
    let remaining = tabs.len().saturating_sub(start + count);
    if remaining > 0 {
        let arrow = Span::styled(format!("{remaining}›"), edge_style);
        if let Some(map) = &mut map {
            map.overflow(column + 1, arrow.width(), false);
        }
        line.push(Span::raw(" "));
        line.push(arrow);
    } else if let Some(text) = map.as_mut().and_then(|map| map.add_button(column, 0)) {
        line.push(Span::styled(text, theme.keycap()));
        append_tab_search(&mut line, map.as_mut(), theme);
    }
    if let Some(map) = &map {
        state
            .tab_pointer
            .preview_order(map, &mut line[first..first + count]);
    }
    frame.render_widget(Paragraph::new(Line::from(line)), area);
    map
}

fn queue_geometry(area: Rect, matches: usize) -> (Rect, usize, usize) {
    let rect = centered_rect(
        area,
        area.width.saturating_sub(2).min(92),
        area.height.saturating_sub(2).min(14 + matches as u16),
    );
    let height = usize::from(rect.height.saturating_sub(2));
    let rows = matches.max(1).min(height.saturating_sub(4).max(1));
    (rect, rows, height.saturating_sub(rows + 3))
}

fn draw_queue_steer(
    frame: &mut Frame,
    state: &AppState,
    review: &super::queue::Review,
    prompt: &str,
) -> Option<super::find::timeline::Page> {
    let theme = Theme::default();
    let area = frame.area();
    frame.render_widget(Clear, area);
    let resume = review.plan == super::queue::QueuePlan::Resume;
    let small = |frame: &mut Frame| {
        frame.render_widget(
            Paragraph::new(if resume {
                "Enlarge to review queue · Esc Back"
            } else {
                "Enlarge to review steering · Esc Back"
            })
            .wrap(ratatui::widgets::Wrap { trim: true })
            .style(theme.muted_style()),
            area,
        );
        None
    };
    if area.width < 44 || area.height < 11 {
        return small(frame);
    }
    let width = usize::from(area.width - 2);
    let target = &review.target;
    let actor = target
        .agent
        .as_deref()
        .unwrap_or(target.owner.mode.as_str());
    let mut body = Vec::new();
    for line in [
        format!("Chat {}", target.owner.id),
        format!(
            "Turn {} · {} · {}/{}",
            review.source.job, actor, target.model.provider, target.model.id
        ),
    ] {
        body.extend(render_text_block(&line, width, theme.muted_style(), &[]));
    }
    body.extend(render_text_block(
        if resume {
            "Send these prompts in order as separate turns after success. Each may add model costs. An interruption pauses the queue."
        } else {
            "Steering may add model costs and move running shell commands to the background. Other prompts stay paused."
        },
        width,Style::new().fg(theme.warning),&[]));
    let size = usize::from(area.height).saturating_sub(body.len() + 5);
    if size == 0 || body.iter().any(|line| line.width() > width) {
        return small(frame);
    }
    // Draw from the current, revision-locked queue. Never store a second
    // copy of the drafts with the confirmation ticket.
    let mut sequence = zeroize::Zeroizing::new(String::new());
    let text = if resume {
        use std::fmt::Write;
        for (index, item) in state.queued()?.iter().enumerate() {
            if index > 0 {
                sequence.push('\n');
            }
            write!(sequence, "{}. {item}", index + 1).ok()?;
        }
        sequence.as_str()
    } else {
        prompt
    };
    let Some((rows, page)) = timeline::prompt_page(text, width, size, &review.page, &theme) else {
        return small(frame);
    };
    let end = (page.top + size).min(page.total);
    let range = format!("Rows {}–{} of {}", page.top + 1, end, page.total);
    let hint = if page.complete() {
        if resume {
            "Ctrl+Y Resume · PgUp/Dn Read · Esc Back"
        } else {
            "Ctrl+Y Steer · PgUp/Dn Read · Esc Back"
        }
    } else {
        "PgDn to review more · Esc Back"
    };
    if range.len() > width || hint.chars().count() > width {
        return small(frame);
    }
    let block = modal_block(
        if resume {
            "Resume queued prompts?".to_owned()
        } else {
            format!("Steer with queued prompt {}?", review.source.index + 1)
        },
        theme.accent,
        &theme,
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);
    body.push(Line::styled(range, theme.muted_style()));
    let bottom = body.len() + size;
    body.extend(rows.into_iter().skip(page.top).take(size));
    body.resize(bottom, Line::default());
    body.push(Line::styled(
        if resume {
            "One numbered item per turn"
        } else {
            "⇥ Tab · ↵ Line break"
        },
        theme.muted_style(),
    ));
    body.push(Line::styled(hint, Style::new().fg(theme.accent)));
    frame.render_widget(Paragraph::new(body), inner);
    Some(page)
}

fn render_queue(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    menu: &super::queue::QueueMenu,
    theme: &Theme,
) -> Option<Box<super::queue::pointer::Frame>> {
    state.queued()?;
    let session = state.session_id?;
    let summary = |index| {
        state
            .followups
            .summary(session, index, state.view.paste_summary)
    };
    let (rect, rows, preview) = queue_geometry(area, menu.matches.len());
    let title = if rect.width >= 48 && state.may_resume_queue() {
        format!(
            "Queued prompts · {} paused · Ctrl+R Resume",
            state.waiting_count()
        )
    } else {
        format!("Queued prompts · {} paused", state.waiting_count())
    };
    let block = modal_frame(theme.accent, theme);
    let inner = block.inner(rect);
    let width = usize::from(inner.width);
    let prefix = format!("◆ {title}   ");
    let placeholder = "▌Search queued prompts";
    let inline = Span::raw(&prefix).width() + Span::raw(placeholder).width() <= width;
    let prefix = if inline { prefix } else { "◆ ".to_owned() };
    let room = width.saturating_sub(Span::raw(&prefix).width());
    let field = if menu.query.is_empty() || menu.filter_rejected {
        if Span::raw(placeholder).width() <= room {
            placeholder.to_owned()
        } else {
            truncate_display("▌Search", room)
        }
    } else {
        let query = palette::near_caret(&menu.query, room.saturating_sub(3), true);
        format!("› {query}▌")
    };
    let block = block.title(Line::from(vec![
        Span::styled(
            prefix,
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ),
        Span::styled(field, Style::new().fg(theme.accent_soft)),
    ]));
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    if width < 1 || inner.height < 3 {
        frame.render_widget(Paragraph::new("Enlarge to review"), inner);
        return None;
    }
    // Keep a reserved row for the summary so filtering does not move
    // prompts or change the number of lines available for preview.
    let hint = if !inline {
        title
    } else if menu.filter_rejected {
        "Filter unavailable".to_owned()
    } else {
        let mut label = match (menu.query.is_empty(), menu.matches.len()) {
            (true, _) => "Type to filter".to_owned(),
            (false, 1) => "1 match".to_owned(),
            (_, count) => format!("{count} matches"),
        };
        if menu.matches.len() > 1 && !menu.deleting && !menu.click_wait {
            label.push_str(" · Home / End First / last");
        }
        let pointer_hint = " · Click to highlight · Wheel to scroll";
        if preview != 0
            && menu.browsing(state)
            && Span::raw(&label).width() + Span::raw(pointer_hint).width() <= width
        {
            label.push_str(pointer_hint);
        }
        label
    };
    let mut lines = vec![Line::styled(
        truncate_display(&hint, width),
        theme.muted_style(),
    )];
    if menu.filter_rejected {
        lines.push(Line::styled(
            "Backspace to restore the previous filter",
            theme.muted_style(),
        ));
    } else if menu.matches.is_empty() {
        lines.push(Line::styled("No matching prompts", theme.muted_style()));
    }
    let start = visible_window(menu.selected, menu.matches.len(), rows);
    for (position, &index) in menu.matches.iter().enumerate().skip(start).take(rows) {
        let Some(prompt) = summary(index) else {
            continue;
        };
        let (marker, style) = if position == menu.selected {
            ("›", Style::new().fg(theme.text).bg(theme.selection_bg))
        } else {
            (" ", Style::new().fg(theme.text))
        };
        let short: String = prompt
            .chars()
            .take(width + 1)
            .map(|ch| if ch.is_control() { ' ' } else { ch })
            .collect();
        let row = format!("{marker} {}  {short}", menu.ordinal(index));
        lines.push(Line::styled(truncate_display(&row, width), style));
    }
    let list = Rect::new(
        inner.x,
        inner.y + 1,
        inner.width,
        lines.len().saturating_sub(1) as u16,
    );
    let undo = state.key_hint("queued_prompt.undo", "Ctrl+U");
    let detail;
    let (hint, color) = if menu.filter_rejected {
        ("Use a single line of up to 256 characters.", theme.warning)
    } else if menu.click_wait && (rect.width < 38 || rect.height < 7 || preview == 0) {
        ("Enlarge to review · Esc back", theme.warning)
    } else if menu.read_only() {
        ("Read only while steering · Esc back", theme.secondary)
    } else if menu.deleting && (rect.width < 38 || rect.height < 7) {
        ("Enlarge to confirm removal", theme.warning)
    } else if menu.deleting {
        let remove = state.key_hint("queued_prompt.delete", "Ctrl+D");
        detail = if remove.is_empty() {
            "Del again to remove · Esc to keep".to_owned()
        } else {
            format!("Del again to remove · {remove} also confirms · Esc to keep")
        };
        (detail.as_str(), theme.warning)
    } else if let Some(warning) = menu.warning {
        (warning, theme.warning)
    } else if state.queue_merge_available() && rect.width >= 38 && rect.height >= 7 && preview != 0
    {
        detail = if state.queue_source().is_some() {
            format!("Ctrl+S Review steer · {undo} Append")
        } else {
            format!("{undo} Append to draft · Esc back")
        };
        (detail.as_str(), theme.secondary)
    } else if state.queue_source().is_some() && !state.composer.is_empty() {
        ("Ctrl+S Review steer · Esc keeps paused", theme.secondary)
    } else if state.queue_source().is_some() {
        (
            "Ctrl+S Review steer · Enter Restore · Closing keeps the queue paused",
            theme.secondary,
        )
    } else if !state.composer.is_empty() {
        (
            "Empty the draft before restoring · Esc keeps paused",
            theme.warning,
        )
    } else if undo.is_empty() {
        (
            "Enter restores a draft · Closing keeps the queue paused",
            theme.secondary,
        )
    } else {
        detail = format!("Enter or {undo} restores a draft · Closing keeps the queue paused");
        (detail.as_str(), theme.secondary)
    };
    lines.push(Line::styled(
        truncate_display(hint, width),
        Style::new().fg(color),
    ));
    let mut pointer = None;
    if let Some(index) = menu.selection().filter(|_| preview > 0) {
        if let Some(draft) = summary(index) {
            let detail = render_text_block(&draft, width, Style::new().fg(theme.text), &[]);
            let count = detail.len();
            let top = menu.offset.min(count.saturating_sub(preview));
            let title = if count > preview {
                format!(
                    "Prompt {} · {}–{} of {count} lines · PgUp / PgDn",
                    menu.ordinal(index),
                    top + 1,
                    top + preview
                )
            } else {
                format!("Prompt {}", menu.ordinal(index))
            };
            lines.push(Line::styled(title, theme.muted_style()));
            let content = Rect::new(
                inner.x,
                inner.y + lines.len() as u16,
                inner.width,
                preview.min(count.saturating_sub(top)) as u16,
            );
            pointer = super::queue::pointer::Frame::painted(
                state,
                menu,
                list,
                content,
                start,
                count.saturating_sub(preview),
            );
            lines.extend(detail.into_iter().skip(top).take(preview));
        }
    }
    frame.render_widget(Paragraph::new(Text::from(lines)), inner);
    pointer
}

fn render_lineage(frame: &mut Frame, area: Rect, menu: &super::lineage::Picker, theme: &Theme) {
    let capacity = super::lineage::Picker::capacity(area);
    let count = menu.rows.len();
    let page = capacity.min(count).max(1);
    let rect = centered_rect(
        area,
        area.width.saturating_sub(2).min(106),
        area.height.min(3 + 2 * page as u16),
    );
    let position = if count == 0 {
        String::new()
    } else {
        format!(" · {} / {count}", menu.selected + 1)
    };
    let block = modal_block(format!("Fork lineage{position}"), theme.accent, theme);
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    let width = usize::from(inner.width);
    if capacity == 0 {
        frame.render_widget(Paragraph::new("Resize to browse forks"), inner);
        return;
    }
    let start = menu
        .selected
        .saturating_sub(page / 2)
        .min(count.saturating_sub(page));
    let mut lines = Vec::new();
    if count == 0 {
        lines.push(Line::styled(
            "No local fork source or direct copies.",
            theme.muted_style(),
        ));
        lines.push(Line::styled(
            "/fork creates an independent chat.",
            theme.muted_style(),
        ));
    }
    for (i, row) in menu.rows.iter().enumerate().skip(start).take(page) {
        let selected = i == menu.selected;
        let (marker, style) = if selected {
            ("›", Style::new().fg(theme.text).bg(theme.selection_bg))
        } else {
            (" ", Style::new().fg(theme.text))
        };
        let relation = if row.source { "Source" } else { "Copy" };
        let id = row.session.id.to_string();
        let id = if width >= 78 { &id } else { &id[..8] };
        let mut title = super::tabs::title_text(&row.session.title);
        title.retain(|c| !super::fork_picker::unsafe_character(c));
        let name = format!("{marker} {relation} {id} · {title}");
        lines.push(Line::styled(truncate_display(&name, width), style));
        let cut = format!("  {}", row.cut(width >= 78));
        lines.push(Line::styled(
            truncate_display(&cut, width),
            if selected {
                Style::new().fg(theme.accent)
            } else {
                theme.muted_style()
            },
        ));
    }
    let hint = if count == 0 {
        "Esc back"
    } else if count > page {
        "↑↓ select · PgUp/Dn · Enter open · Esc back"
    } else {
        "↑↓ select · Enter open · Esc back"
    };
    lines.push(Line::styled(
        truncate_display(hint, width),
        theme.muted_style(),
    ));
    frame.render_widget(Paragraph::new(lines), inner);
}

fn tab_picker_fits(area: Rect) -> bool {
    area.width >= 38 && area.height >= 8
}

fn tab_query_fits(area: Rect, query: &str) -> bool {
    // Outer margin, border, query prefix, full marker and cursor.
    super::sessions::literal_id(query).is_none()
        || usize::from(area.width) >= 7 + super::tabs::MENTION_LEN
}

fn reply_label(state: &AppState, expected: super::tabs::Destination, area: Rect) -> Option<String> {
    let id = expected.target.id;
    if state.directory_blurred || super::tabs::Destination::capture(state, id) != Some(expected) {
        return None;
    }
    let title = &state.tabs.find(id)?.title;
    let label = format!("@{title} · {}", &id.to_string()[..8]);
    // Same dimensions as the modal below, including the selection marker.
    let width = area.width.saturating_sub(2).min(92).saturating_sub(4);
    (Span::raw(&label).width() <= usize::from(width)).then_some(label)
}

// Keep a recognizable fragment of the reply next to the selected
// destination. Only a fully painted and validated paragraph qualifies.
// The separate target row always shows the exact short id for review.
fn linked_reply_context(
    state: &AppState,
    link: &super::tabs::Link,
    area: Rect,
    width: u16,
    theme: &Theme,
) -> Option<Line<'static>> {
    let stamp = link.visible_reply?.hash?;
    if state.transcript_epoch != link.epoch
        || state.completed_reply != Some((link.message, link.created))
        || !matches!(state.transcript.get(link.index),
            Some(TranscriptEntry::Assistant {message_id, ..}) if *message_id == link.message)
        || state.last_stop != Some(TurnStopReason::Completed)
        || state.last_exit_code != 0
        || !state.turn_finished_seen
        || state.stream_assistant.is_some()
        || state.partial_prompts.contains(&link.index)
        || state.directory_blurred
    {
        return None;
    }
    // Never highlight a different destination from the row Enter would
    // open. The fixed review does not accept queries or reordered rows.
    if !matches!(&state.overlay,
        Overlay::Tabs { query, matches, selected, closed: false, filter_rejected: false, .. }
        if query.is_empty() && link.choices.get(*selected) == Some(&link.destination)
            && matches.iter().copied().eq(link.choices.iter().map(|choice| choice.target.id))
    ) {
        return None;
    }
    let id = link.destination.target.id;
    let ("assistant", raw) = super::export::VisibleText::new(state).part(link.index)? else {
        return None;
    };
    if raw.len() > 4096 || blake3::hash(raw.as_bytes()) != stamp {
        return None;
    }
    let targets = super::tabs::reply_targets(raw, state.view.markdown_source)?;
    let span = &targets.iter().find(|target| target.id == id)?.visible;
    let text = zeroize::Zeroizing::new(raw.replace('`', ""));
    let before = text.get(..span.start)?.rsplit("\n\n").next()?;
    let after = text.get(span.end..)?.split("\n\n").next()?;
    let paragraph = (span.start - before.len())..(span.end + after.len());
    if before.is_empty() && after.is_empty() {
        return None;
    }
    let mut pieces = vec![Span::styled("Reply · ", theme.muted_style())];
    let mut cursor = paragraph.start;
    for target in targets
        .iter()
        .filter(|t| paragraph.contains(&t.visible.start))
    {
        let Some(&choice) = link
            .choices
            .iter()
            .find(|choice| choice.target.id == target.id)
        else {
            // Current, unknown and unavailable IDs remain part of the
            // original prose. Do not look them up while drawing.
            continue;
        };
        reply_label(state, choice, area)?;
        let title = &state.tabs.find(target.id)?.title;
        let style = if choice == link.destination {
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(theme.text)
        };
        pieces.push(Span::raw(
            text.get(cursor..target.visible.start)?.to_owned(),
        ));
        pieces.push(Span::styled(format!("@{title}"), style));
        cursor = target.visible.end;
    }
    pieces.push(Span::raw(text.get(cursor..paragraph.end)?.to_owned()));
    let line = Line::from(pieces);
    (line.width() <= usize::from(width)).then_some(line)
}

fn render_tab_picker(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &Theme,
) -> Option<Box<tab_picker::Frame>> {
    let Overlay::Tabs {
        query,
        matches,
        selected,
        closed,
        filter_rejected,
        ..
    } = &state.overlay
    else {
        return None;
    };
    let closed = *closed;
    let unread_count = state.tabs.open.iter().filter(|t| t.unread()).count();
    let reviewed = state
        .tab_link
        .as_deref()
        .filter(|link| !link.choices.is_empty());
    let multiple = reviewed.is_some_and(|links| links.choices.len() > 1);
    let modal_width = super::tabs::Rename::modal_width(area.width, state.tabs.rename.as_deref());
    let suggestion = state
        .tabs
        .rename
        .as_ref()
        .and_then(|edit| edit.suggestion.as_ref())
        .and_then(|title| title.line(usize::from(modal_width.saturating_sub(2))));
    let rect = centered_rect(
        area,
        modal_width,
        area.height.saturating_sub(2).min(
            matches.len().clamp(1, 12) as u16 + 4 + u16::from(multiple || suggestion.is_some()),
        ),
    );
    if let Some(links) = reviewed {
        let block = modal_block(
            format!("Linked chats · {}", links.choices.len()),
            theme.accent,
            theme,
        );
        let inner = block.inner(rect);
        frame.render_widget(Clear, rect);
        frame.render_widget(block, rect);
        if !tab_picker_fits(area) || state.directory_blurred {
            return None;
        }
        let room = usize::from(inner.height.saturating_sub(2));
        // The preview must never reveal a title outside the visible list.
        // Keep the rows in reading order above a multi-destination preview.
        let mut context = if room >= links.choices.len() + usize::from(multiple) {
            linked_reply_context(state, links, area, inner.width, theme)
        } else {
            None
        };
        let rows = room.min(links.choices.len());
        let start = visible_window(*selected, links.choices.len(), rows);
        let heading = if multiple { None } else { context.take() };
        let mut lines =
            vec![heading.unwrap_or_else(|| Line::styled("In reply order", theme.muted_style()))];
        for (index, &choice) in links.choices.iter().enumerate().skip(start).take(rows) {
            let (prefix, style) = if index == *selected {
                ("› ", Style::new().fg(theme.text).bg(theme.selection_bg))
            } else {
                ("  ", Style::new().fg(theme.text))
            };
            lines.push(match reply_label(state, choice, area) {
                Some(label) => Line::styled(format!("{prefix}{label}"), style),
                None => Line::styled(format!("{prefix}Unavailable"), theme.muted_style()),
            });
        }
        lines.extend(context);
        lines.push(Line::styled(
            "↑↓ Choose · Enter open · Esc back",
            theme.muted_style(),
        ));
        frame.render_widget(Paragraph::new(lines), inner);
        return None;
    }
    let block = modal_block(
        if closed {
            format!("Recently closed tabs · {}", state.tabs.closed().count())
        } else {
            let mut title = format!(
                "Open tabs · {} · {unread_count} unread",
                state.tabs.open.len()
            );
            if !*filter_rejected && state.view.mouse_capture && tab_strip_visible(area, state) {
                let available = usize::from(rect.width.saturating_sub(5));
                for hint in [
                    " · Drag to move",
                    " · Middle-click closes",
                    " · Right-click picks",
                ] {
                    if title.chars().count() + hint.chars().count() > available {
                        break;
                    }
                    title.push_str(hint);
                }
            }
            title
        },
        theme.accent,
        theme,
    );
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    if *filter_rejected {
        let limit = usize::from(inner.width.saturating_sub(3));
        let lines = vec![
            Line::styled(
                "Ctrl+U clear filter · Backspace edit",
                Style::new().fg(theme.accent),
            ),
            Line::styled(super::tabs::INVALID_QUERY, Style::new().fg(theme.warning)),
            Line::styled(
                format!("› {}▌", tail_display(query, limit)),
                theme.muted_style(),
            ),
        ];
        frame.render_widget(Paragraph::new(lines), inner);
        return None;
    }
    if !tab_query_fits(area, query) {
        frame.render_widget(Paragraph::new("Widen for chat ID"), inner);
        return None;
    }
    if closed && !tab_picker_fits(area) {
        frame.render_widget(Paragraph::new("Resize to reopen a tab"), inner);
        return None;
    }
    if state.tabs.rename.is_some() && state.tabs.action_frame.is_none() {
        frame.render_widget(
            Paragraph::new("Tab changed or too little room · Esc back"),
            inner,
        );
        return None;
    }
    let width = usize::from(inner.width);
    let filter_fits = Span::raw(query.as_str()).width() + 3 <= width;
    let unfiltered = query.is_empty();
    let query = if unfiltered {
        if width >= 44 {
            "Type to filter · paste @session:ID".to_owned()
        } else {
            "Type to filter".to_owned()
        }
    } else if super::sessions::literal_id(query).is_some() {
        query.trim().to_owned()
    } else {
        tail_display(query, width.saturating_sub(3))
    };
    let mut lines = if let Some(rename) = &state.tabs.rename {
        let mut spans = vec![Span::styled("Rename › ", Style::new().fg(theme.accent))];
        spans.extend(editor_spans(&rename.editor, width.saturating_sub(9), theme));
        vec![Line::from(spans)]
    } else {
        vec![Line::styled(
            format!("› {query}▌"),
            Style::new().fg(theme.accent),
        )]
    };
    if let Some(line) = suggestion {
        lines.push(Line::styled(line, Style::new().fg(theme.accent)));
    }
    let rows = usize::from(inner.height)
        .saturating_sub(lines.len() + 1)
        .max(1);
    let start = visible_window(*selected, matches.len(), rows);
    let mut picker = if filter_fits && tab_picker_fits(area) {
        tab_picker::Frame::capture(
            state,
            frame.area().as_size(),
            start..(start + rows).min(matches.len()),
        )
    } else {
        None
    };
    if matches.is_empty() {
        let empty = if closed && state.tabs.recently_closed().is_none() {
            "No recently closed tabs."
        } else {
            "No matching tabs"
        };
        lines.push(Line::styled(empty, theme.muted_style()));
    }
    for (position, &id) in matches.iter().enumerate().skip(start).take(rows) {
        let Some((index, tab)) = state
            .tabs
            .entries(closed)
            .enumerate()
            .find(|(_, tab)| tab.id == id)
        else {
            continue;
        };
        let current = if Some(id) == state.session_id {
            " [current]"
        } else {
            ""
        };
        let unread = tab_status(state, tab, theme).label;
        let draft = if state.tab_has_draft(id) {
            " [draft]"
        } else {
            ""
        };
        let worker = if tab.parent.is_some() {
            " [worker]"
        } else {
            ""
        };
        let (marker, style) = if position == *selected {
            ("›", Style::new().fg(theme.text).bg(theme.selection_bg))
        } else {
            (" ", Style::new().fg(theme.text))
        };
        let row = if closed {
            let short = &id.to_string()[..8];
            format!("{marker} {short}{draft}{worker}  {}", tab.title)
        } else {
            format!(
                "{marker} {:>2} {current}{unread}{draft}{worker}  {}",
                index + 1,
                tab.title
            )
        };
        if let Some(picker) = &mut picker {
            picker.add(tab, inner, lines.len(), Span::raw(row.as_str()).width());
        }
        lines.push(Line::styled(truncate_display(&row, width), style));
    }
    if !unfiltered && state.tabs.rename.is_none() {
        let clear = Span::styled(" · Ctrl+U clear filter", theme.muted_style());
        if lines[0].width() + clear.width() <= width {
            lines[0].spans.push(clear);
        }
    }
    if unfiltered && picker.as_ref().is_some_and(|frame| frame.all_clickable()) {
        let hint = if closed {
            " · Wheel to browse · Click to reopen"
        } else {
            " · Wheel to browse · Click to switch"
        };
        let span = Span::styled(hint, theme.muted_style());
        if lines[0].width() + span.width() <= width {
            lines[0].spans.push(span);
        }
    }
    let pick_hint;
    let hint = if let Some(rename) = &state.tabs.rename {
        if rename
            .suggestion
            .as_ref()
            .is_some_and(|title| title.running())
        {
            "Type to edit instead"
        } else if rename.review_clipped(width) {
            "Title clipped · widen or edit to save"
        } else {
            rename
                .error
                .unwrap_or("Enter saves · Ctrl+U clears · Esc cancels")
        }
    } else if closed {
        pick_hint = state
            .picker_submit_hint()
            .map(|key| format!("{key} reopens · Ctrl+L open tabs"));
        pick_hint.as_deref().unwrap_or("Ctrl+L open tabs")
    } else if state
        .tab_link
        .as_ref()
        .is_some_and(|link| matches.get(*selected) == Some(&link.destination.target.id))
    {
        if state.tab_mention.is_some() {
            "Enter opens mentioned chat · Esc back · Tab inserts @session:ID"
        } else {
            "Enter opens mentioned chat · Esc back"
        }
    } else if state.tab_mention.is_some() && state.tabs.recently_closed().is_some() {
        "Tab inserts @session:ID · Shift+←/→ move · Ctrl+L closed tabs · Ctrl+R reopen last"
    } else if state.tab_mention.is_some() {
        pick_hint = state.picker_submit_hint().map(|key| {
            format!(
                "Tab inserts @session:ID · {key} switches · Shift+←/→ moves · Ctrl+L closed tabs"
            )
        });
        pick_hint
            .as_deref()
            .unwrap_or("Tab inserts @session:ID · Shift+←/→ moves · Ctrl+L closed tabs")
    } else if state.tabs.recently_closed().is_some() {
        "Shift+←/→ move · Ctrl+L closed tabs · Ctrl+R reopen last"
    } else {
        "Shift+←/→ move · Closing a tab keeps the chat and unsent input"
    };
    lines.push(Line::styled(
        truncate_display(hint, width),
        theme.muted_style(),
    ));
    frame.render_widget(Paragraph::new(lines), inner);
    picker
}

fn render_exit_review(frame: &mut Frame, area: Rect, state: &AppState, theme: &Theme) -> bool {
    let width = usize::from(area.width.min(63).saturating_sub(2));
    let warnings = if state.session_id.is_none() {
        &["This unsent draft will be discarded."][..]
    } else {
        &[
            "Unsaved drafts will be lost.",
            "Queued prompts, stashes and staged files will be discarded.",
            "Running background shells will stop.",
        ][..]
    };
    let mut lines: Vec<_> = warnings
        .iter()
        .flat_map(|line| markdown::wrap_line(Line::raw(*line), width.max(1), WrapMode::Word, &[]))
        .collect();
    lines.push(Line::styled("y Exit · n / Esc Stay", theme.keycap()));
    let rect = centered_rect(area, 63, lines.len() as u16 + 2);
    let block = modal_block("Exit TruongCode?".into(), theme.warning, theme);
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    let pause = if !state.exit_ready() {
        Some("Exit paused. Esc keeps the draft.")
    } else if inner.width < 32
        || lines.len() > usize::from(inner.height)
        || lines.iter().any(|line| line.width() > width)
    {
        Some("Resize to review. Esc keeps the draft.")
    } else {
        None
    };
    if let Some(hint) = pause {
        frame.render_widget(
            Paragraph::new(hint).wrap(ratatui::widgets::Wrap { trim: true }),
            inner,
        );
        return false;
    }
    frame.render_widget(Paragraph::new(lines), inner);
    true
}

fn render_fast_review(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    review: &super::state::FastReview,
    theme: &Theme,
) -> bool {
    let rect = centered_rect(area, area.width.min(76), area.height.min(10));
    let block = modal_block("Fast mode · one turn".into(), theme.warning, theme);
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    if state.directory_blurred || !review.current(state) {
        frame.render_widget(
            Paragraph::new("Review paused · Esc keeps the draft."),
            inner,
        );
        return false;
    }
    let scope = &review.scope;
    // Reviewing the price must not open folded blocks. The original
    // text remains bound to confirmation, never to the display labels.
    let visible = state.projected_draft();
    let folded = (!visible.folds.is_empty()).then(|| visible.chars.iter().collect::<String>());
    let preview = markdown::sanitize(folded.as_deref().unwrap_or(&review.draft))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let preview = if preview.is_empty() || review.draft.trim().is_empty() {
        "Attachments only"
    } else {
        &preview
    };
    let width = usize::from(inner.width);
    let lines = vec![
        Line::styled(
            " Estimated 2× token cost for this turn",
            Style::new().fg(theme.warning).add_modifier(Modifier::BOLD),
        ),
        Line::styled(
            format!(" {} / {}", scope.model.provider, scope.model.id),
            Style::new().fg(theme.text),
        ),
        Line::styled(
            format!(
                " {} · {} · {} files",
                scope.agent,
                scope.mode,
                review.files.len()
            ),
            theme.muted_style(),
        ),
        Line::raw(""),
        Line::styled(
            truncate_display(&format!(" › {preview}"), width),
            Style::new().fg(theme.accent_soft),
        ),
        Line::styled(
            " Later prompts and workers use standard speed.",
            theme.muted_style(),
        ),
        Line::raw(""),
        Line::from(vec![
            Span::styled(" Ctrl+Y ", theme.keycap()),
            Span::raw(" Send Fast    "),
            Span::styled(" Esc ", theme.keycap()),
            Span::raw(" Keep draft"),
        ]),
    ];
    if area.width < 56
        || area.height < 12
        || lines.len() > usize::from(inner.height)
        || lines.iter().any(|line| line.width() > width)
    {
        frame.render_widget(
            Paragraph::new("Enlarge the terminal to review pricing. Esc keeps the draft.")
                .wrap(ratatui::widgets::Wrap { trim: true }),
            inner,
        );
        return false;
    }
    frame.render_widget(Paragraph::new(lines), inner);
    true
}

fn render_workspaces(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    menu: &super::workspace::WorkspaceMenu,
    theme: &Theme,
) -> Option<Box<tab_picker::Frame>> {
    if let Some(form) = &menu.checkout {
        checkout::draw(frame, area, form, theme, &state.keymap);
        return None;
    }
    if let Some(review) = &menu.review {
        move_session::draw(frame, area, review, theme);
        return None;
    }
    if menu.list.is_chats() {
        return workspace_chats::draw(frame, area, state, menu, theme);
    }
    workspace_paths::draw(frame, area, state, menu, theme)
}

/// Compare actual marked graphemes across soft wraps. A partial match
/// in either the transcript or the Find line cannot authorize an excerpt.
fn marked_find_text(frame: &mut Frame, area: Rect, mut text: &str, theme: &Theme) -> bool {
    let buffer = frame.buffer_mut();
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let cell = &buffer[(x, y)];
            if cell.bg == theme.accent
                && cell.fg == theme.ink
                && cell
                    .modifier
                    .contains(Modifier::UNDERLINED | Modifier::BOLD)
            {
                let Some(rest) = text.strip_prefix(cell.symbol()) else {
                    return false;
                };
                text = rest;
            }
        }
    }
    text.is_empty()
}

fn render_find(
    frame: &mut Frame,
    area: Rect,
    transcript: Rect,
    find: &mut super::find::Preview<'_>,
    state: &AppState,
    theme: &Theme,
) {
    let width = usize::from(area.width);
    let label = format!(" Find  {}/{}   ", find.position, find.total);
    let query = tail_display(find.query, width.saturating_sub(label.len() + 1));
    let header = Line::from(vec![
        Span::styled(label, theme.keycap()),
        Span::styled(format!("{query}▌"), Style::new().fg(theme.accent)),
    ]);
    let context = find.current.as_ref().map_or_else(
        || Line::styled(" No matching messages", theme.muted_style()),
        |hit| hit.line(true, width, theme),
    );
    const ASK: &str = "Ctrl+B ask";
    let fits = area.height >= 2
        && width >= 28
        && query == find.query
        && header.width() + ASK.len() < width;
    frame.render_widget(
        Paragraph::new(vec![header, context]).style(Style::new().bg(theme.surface)),
        area,
    );
    if !fits || !state.may_ask_found() {
        return;
    }
    let Some(passage) = find.current.as_ref().and_then(|hit| hit.passage(state)) else {
        return;
    };
    if !marked_find_text(frame, area, &passage.text, theme)
        || !marked_find_text(frame, transcript, &passage.text, theme)
    {
        return;
    }
    let cue = Rect::new(area.right() - ASK.len() as u16, area.y, ASK.len() as u16, 1);
    frame.render_widget(Span::styled(ASK, theme.keycap()), cue);
    find.mark_ask(state, usize::from(transcript.width), frame.area().as_size());
}

// Leave the list in place when the highlight moves. The detail reuses
// only the bounded, public label from the already authorized picker.
fn skill_detail(
    state: &AppState,
    width: usize,
    available: usize,
    theme: &Theme,
) -> (usize, Vec<Line<'static>>) {
    let Overlay::Skills {
        rows,
        matches,
        selected,
        ..
    } = &state.overlay
    else {
        return (available, Vec::new());
    };
    let Some(menu) = &state.skill_menu else {
        return (available, Vec::new());
    };
    if width < 10
        || menu.widest <= width
        || !menu.focused
        || !state.prompt_available()
        || matches
            .get(*selected)
            .is_some_and(|&i| menu.remote_row(i).is_some())
    {
        return (available, Vec::new());
    }
    // Keep at least half the viewport for matches when the list is long.
    // A separator and at most six wrapped lines use the remaining rows.
    let limit = available
        .saturating_sub(matches.len().min(available.div_ceil(2)) + 1)
        .min(6)
        .min(menu.widest.div_ceil(width) + 1);
    if limit == 0 {
        return (available, Vec::new());
    }
    let list = available - limit - 1;
    let Some((id, label)) = matches.get(*selected).and_then(|&i| rows.get(i)) else {
        return (list, Vec::new());
    };
    if label.is_empty()
        || id.len() + 3 > width
        || id.len() + 5 + Span::raw(label.as_str()).width() <= width
        || !menu.current(state)
    {
        return (list, Vec::new());
    }
    let (mut lines, hidden) =
        markdown::preview_text_block(label, width - 1, theme.muted_style(), &[], limit);
    if hidden != 0 {
        if let Some(last) = lines.last_mut() {
            last.push_span(Span::styled("…", theme.muted_style()));
        }
    }
    (list, lines)
}

fn render_navigation(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &Theme,
    transcript_width: usize,
    painted_skill: &mut Option<Box<super::app::skill_pointer::Frame>>,
) -> Option<super::find::Selection> {
    let mut hits = Vec::new();
    let mut projection = None;
    let (title, query, matches, selected, skills) = match &state.overlay {
        Overlay::Navigation {
            owner,
            prompts_only,
            query,
            filter_rejected,
            matches,
            selected,
            ..
        } => {
            if *owner != (state.session_id, state.transcript_epoch) || !state.prompt_available() {
                return None;
            }
            let name = if *prompts_only { "Timeline" } else { "Find" };
            if *filter_rejected {
                let rect = centered_rect(
                    area,
                    area.width.saturating_sub(2).min(52),
                    area.height.saturating_sub(2).min(5),
                );
                let block = modal_block(name.into(), theme.accent, theme);
                let inner = block.inner(rect);
                frame.render_widget(Clear, rect);
                frame.render_widget(block, rect);
                let mut lines = vec![
                    Line::styled("Filter rejected", Style::new().fg(theme.warning)),
                    Line::styled("Ctrl+U clear filter", Style::new().fg(theme.accent)),
                ];
                let hint =
                    Line::styled("Use one line of up to 256 characters.", theme.muted_style());
                if hint.width() <= usize::from(inner.width) {
                    lines.push(hint);
                }
                frame.render_widget(Paragraph::new(lines), inner);
                return None;
            }
            hits = super::find::search(state, *prompts_only, query, transcript_width);
            let current = projection.insert(super::find::Selection::new(
                &hits,
                matches.get(*selected).copied(),
            ));
            let suffix = if state.timeline_can_preview() {
                "Tab Preview"
            } else {
                "newest first"
            };
            (
                format!("{name} · {} results · {suffix}", current.matches.len()),
                query,
                &current.matches,
                &current.selected,
                None,
            )
        }
        Overlay::Skills {
            rows,
            query,
            matches,
            selected,
        } => (
            format!(
                "Skills · {} result{}",
                matches.len(),
                if matches.len() == 1 { "" } else { "s" }
            ),
            query,
            matches,
            selected,
            Some(rows),
        ),
        _ => return None,
    };
    let limit = state
        .skill_menu
        .as_ref()
        .filter(|_| skills.is_some())
        .map_or(94, |menu| menu.remote_width.max(94));
    let rect = centered_rect(
        area,
        area.width.saturating_sub(2).min(limit),
        area.height.saturating_sub(2).min(18),
    );
    let block = modal_block(title, theme.accent, theme);
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    if skills.is_some() && state.skill_menu.as_ref().is_some_and(|menu| !menu.focused) {
        frame.render_widget(
            Paragraph::new("Focus this terminal to continue").style(theme.muted_style()),
            inner,
        );
        return None;
    }
    let width = usize::from(inner.width);
    let mut lines = vec![Line::styled(
        format!("› {}▌", tail_display(query, width.saturating_sub(3))),
        Style::new().fg(theme.accent),
    )];
    if matches.is_empty() {
        let empty = if skills.is_some() {
            "No matching skills"
        } else {
            "No matching messages"
        };
        lines.push(Line::styled(empty, theme.muted_style()));
    }
    let (rows, detail) = skill_detail(
        state,
        width,
        usize::from(inner.height.saturating_sub(1)),
        theme,
    );
    let start = visible_window(*selected, matches.len(), rows);
    if skills.is_some() && state.prompt_available() {
        *painted_skill = Some(Box::new(super::app::skill_pointer::Frame::new(
            frame.area().as_size(),
            *selected,
        )));
    }
    for (pos, &index) in matches.iter().enumerate().skip(start).take(rows) {
        let marker = if pos == *selected { "›" } else { " " };
        let style = if pos == *selected {
            Style::new().bg(theme.selection_bg).fg(theme.text)
        } else {
            Style::new().fg(theme.text)
        };
        if let Some(rows) = skills {
            if let Some((id, label)) = rows.get(index) {
                // IDs use ASCII. Never arm a selection when truncation
                // would make two distinct entries look identical.
                // MCP aliases are only actionable with their full origin.
                let remote = state
                    .skill_menu
                    .as_ref()
                    .and_then(|menu| menu.remote_row(index));
                if id.len().saturating_add(3) > width
                    || remote.is_some_and(|(_, server)| id.len() + server.len() + 9 > width)
                {
                    lines.push(Line::styled(
                        truncate_display("Widen to view ID", width),
                        theme.muted_style(),
                    ));
                    continue;
                }
                // An ellipsis costs one column. Keep the entire ID, even
                // when it consumes the very last cell in the row.
                let text = if id.len() + 5 >= width {
                    format!("{marker} @{id}")
                } else {
                    truncate_display(&format!("{marker} @{id}  {label}"), width)
                };
                let line = Line::styled(text, style);
                if let (Some(layout), Some(menu)) = (painted_skill.as_mut(), &state.skill_menu) {
                    let bounds = Rect::new(
                        inner.x,
                        inner.y + 1 + (pos - start) as u16,
                        line.width().min(width) as u16,
                        1,
                    );
                    layout.add(bounds, pos, index, menu.label_key(id, label));
                }
                lines.push(line);
            }
        } else if let Some(hit) = hits.get(pos) {
            let time = state.timeline_time(index, width);
            let room = time
                .as_ref()
                .map_or(width, |value| width.saturating_sub(value.len() + 1));
            let mut line = hit.line(pos == *selected, room, theme);
            if let Some(value) = time {
                let gap = width.saturating_sub(line.width() + value.len());
                line.push_span(Span::styled(" ".repeat(gap), style));
                line.push_span(Span::styled(value, style.fg(theme.muted)));
            }
            lines.push(line);
        }
    }
    if !detail.is_empty() {
        lines.resize(rows + 1, Line::default());
        lines.push(Line::styled("─".repeat(width), theme.muted_style()));
        lines.extend(detail);
    }
    frame.render_widget(Paragraph::new(Text::from(lines)), inner);
    if let Some(current) = &mut projection {
        current.timeline_painted = width >= 40
            && rows != 0
            && current.selected >= start
            && current.selected < start + rows
            && current.matches.get(current.selected).is_some();
        if current.timeline_painted {
            current.mark_page(state, hits.get(current.selected), frame.area().as_size());
        }
        if current.timeline_painted
            && state.view.mouse_capture
            && state
                .timeline_menu()
                .is_some_and(|menu| menu.current(state))
        {
            current.rows = Some(Box::new(super::find::timeline_rows::Rows::new(
                inner,
                start,
                &current.matches,
                current.selected,
            )));
        }
    }
    projection
}

// Pair short rows on wide screens. Long descriptions always get their own
// line, preserving natural wrapping and navigation on narrow screens.
fn append_help_rows(
    content: &mut Vec<Line<'static>>,
    inner_width: usize,
    rows: impl Iterator<Item = Line<'static>>,
) {
    let mut second_column = false;
    for line in rows {
        let right = line.width();
        if second_column {
            if let Some(previous) = content.last_mut() {
                let left = previous.width();
                // Keep the normal center alignment, but allow the gutter
                // to move a little when two unequal labels fit on one line.
                let middle = inner_width / 2;
                let start = (left + 2).max(middle.saturating_sub(6));
                let end = inner_width.saturating_sub(right).min(middle + 6);
                if start <= end {
                    let gap = middle.clamp(start, end) - left;
                    previous.spans.push(Span::raw(" ".repeat(gap)));
                    previous.spans.extend(line.spans);
                    second_column = false;
                    continue;
                }
            }
        }
        second_column = right + 2 <= inner_width / 2 + 6;
        content.push(line);
    }
}

fn render_help(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &Theme,
) -> Option<HelpScroll> {
    let leader = state.help_scroll.leader;
    if area.width < 30 || area.height < if leader { 5 } else { 8 } {
        return None;
    }
    // The full guide pairs shortcut and command summaries. Let each column
    // use up to 80 cells on wide terminals before stacking those rows.
    let max_width = if leader { 136 } else { 162 };
    let width = area
        .width
        .saturating_sub(6)
        .clamp(44, max_width)
        .min(area.width);
    let inner_width = usize::from(width.saturating_sub(2)).max(1);
    let mut content: Vec<Line<'static>> = Vec::new();
    // Match one visible label and description at a time, before packing
    // columns or wrapping. Never read command bodies or the composer.
    let filter = state.help_filter.as_deref();
    let normalize = |text: &str| {
        text.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    let query = filter
        .map(|filter| normalize(&filter.query))
        .unwrap_or_default();
    let include =
        |line: &Line<'_>| query.is_empty() || normalize(&line.to_string()).contains(&query);
    let present = |label: String, action: &str| {
        Line::from(vec![
            Span::styled(label, theme.keycap()),
            Span::raw("  "),
            Span::styled(state.shortcut_text(action), Style::new().fg(theme.text)),
        ])
    };
    let binding = |(key, action): &(&str, &'static str)| {
        let (key, action) = state.keymap.help_group(key, action);
        let key = if key == "Ctrl+X I or /media" && !state.media_command_present() {
            "Ctrl+X I"
        } else {
            key
        };
        let label = match key.strip_prefix("Ctrl+X ") {
            Some(rest) if filter.is_some() => {
                // "Ctrl+X D / U" should also be found by typing "Ctrl+X U".
                // Keep any trailing "or /command" alias on the same row.
                let (chords, alias) = rest.split_at(rest.find(" or ").unwrap_or(rest.len()));
                let primary = chords.replace(" / ", " / Ctrl+X ");
                if state.leader_label() == "Ctrl+X/F11" {
                    let alternate = chords.replace(" / ", " / F11 ");
                    format!(" Ctrl+X {primary} / F11 {alternate}{alias} ")
                } else {
                    format!(" Ctrl+X {primary}{alias} ")
                }
            }
            _ => format!(" {key} "),
        };
        let label = if state.leader_label() == "Ctrl+X/F11" {
            label
        } else {
            state.shortcut_text(&label)
        };
        present(label, state.view.binding_action(key, action))
    };
    let custom = || {
        state
            .keymap
            .rows(state.view, leader)
            .into_iter()
            .map(|(label, action)| present(format!(" {label} "), action))
    };
    // A bare "/" opens the palette. Named commands belong alongside
    // the slash list, leaving shortcuts and permission controls together.
    let named_command = |key: &str| key.starts_with('/') && key != "/";
    let keys = |leader: bool| {
        KEY_BINDINGS
            .iter()
            .filter(move |(key, _)| {
                !named_command(key)
                    && key.starts_with("Ctrl+X ") == leader
                    && state.keymap.retain_help(key)
            })
            .map(binding)
    };
    let browser = state.help_scroll.browser;
    if let Some(menu) = browser {
        let details = menu.detailed || filter.is_some();
        let rows = menu
            .entries(state)
            .into_iter()
            .map(|entry| {
                let mut row = Line::from(vec![
                    Span::styled(format!(" {} ", entry.key), theme.keycap()),
                    Span::raw("  "),
                    Span::styled(entry.name, Style::new().fg(theme.text)),
                ]);
                if !entry.status.is_empty() {
                    row.spans.push(Span::styled(
                        format!(" · {}", entry.status),
                        Style::new().fg(theme.accent),
                    ));
                }
                // Keep IDs visible when filtering. A match always explains
                // itself on a single binding even if it wraps on a small screen.
                if details {
                    row.spans.push(Span::styled(
                        format!(" · {}", entry.id),
                        theme.muted_style(),
                    ));
                }
                row
            })
            .filter(include);
        if details {
            content.extend(rows);
        } else {
            append_help_rows(&mut content, inner_width, rows);
        }
        if filter.is_none() {
            if content.is_empty() {
                content.push(Line::styled(
                    "No shortcuts in this group",
                    theme.muted_style(),
                ));
            }
            content.push(Line::styled(
                "Change bindings with /settings keys",
                theme.muted_style(),
            ));
        }
    } else if !leader {
        if filter.is_none() {
            content.push(Line::from(Span::styled(
                "Keymap · O opens the TruongCode README online",
                Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
            )));
        }
        append_help_rows(
            &mut content,
            inner_width,
            custom().chain(keys(false)).filter(include),
        );
        // Show the safety controls before the extensible list of commands.
        let safety = [
            "Permission modal: y allow once · a allow always · n / Esc deny",
            "Question form: ↑↓ highlight · Space select/toggle · Enter submit · Esc skip · Ctrl+C cancel turn · Tab/Shift+Tab fields",
            "Secret prompt: type the value (shown as • per character) · Tab/←→ project/global scope · Enter save · Esc skip · Ctrl+C cancel turn",
        ];
        content.extend(
            safety
                .into_iter()
                .map(|line| {
                    Line::styled(
                        line,
                        Style::new().fg(theme.muted).add_modifier(Modifier::ITALIC),
                    )
                })
                .filter(include),
        );
        if filter.is_none() {
            content.push(Line::from(Span::styled(
                "Slash commands",
                Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
            )));
        }
        // Keep the mode, chat and attachment pairs together at the start of
        // the help list. Keymap hints can grow, and commands such as /paste-image
        // must not push /detach off the first page while /attach stays visible.
        // Searching and the actual command palette retain their original order.
        use super::completions::{BuiltinCommand as Builtin, SlashCommandKind};
        let quick = |command: &super::completions::SlashCommand| {
            filter.is_none()
                && matches!(
                    command.kind,
                    SlashCommandKind::Builtin(
                        Builtin::Plan
                            | Builtin::Build
                            | Builtin::Sessions
                            | Builtin::Agent
                            | Builtin::Attach
                            | Builtin::Detach
                    )
                )
        };
        let commands = state
            .commands
            .iter()
            .filter(|command| quick(command))
            .chain(state.commands.iter().filter(|command| !quick(command)))
            .map(|command| {
                let description = state.command_description(command, None);
                let description = match command.overrides_summary() {
                    Some(summary) => format!("{description} · {summary}"),
                    None => description.into_owned(),
                };
                Line::from(vec![
                    Span::styled(
                        format!(" /{:<9} ", command.name),
                        Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(description, Style::new().fg(theme.muted)),
                ])
            });
        append_help_rows(&mut content, inner_width, commands.filter(include));
        append_help_rows(
            &mut content,
            inner_width,
            KEY_BINDINGS
                .iter()
                .filter(|(key, _)| named_command(key))
                .map(binding)
                .filter(include),
        );
    }
    let has_prefix = browser.is_none() && state.leader_label() != "Unbound";
    if filter.is_none() && has_prefix {
        content.push(Line::from(Span::styled(
            if leader {
                format!("Press {}, then the key", state.leader_label())
            } else {
                format!("{} shortcuts", state.leader_label())
            },
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        )));
    }
    if leader && browser.is_none() {
        append_help_rows(&mut content, inner_width, custom().filter(include));
    }
    if has_prefix {
        append_help_rows(&mut content, inner_width, keys(true).filter(include));
    }
    if !leader && browser.is_none() {
        if filter.is_none() {
            content.push(Line::from(Span::styled(
                "Editing a draft",
                Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
            )));
        }
        append_help_rows(
            &mut content,
            inner_width,
            EDIT_BINDINGS
                .iter()
                .filter(|(key, _)| state.keymap.retain_help(key))
                .map(binding)
                .filter(include),
        );
    }
    if content.is_empty() {
        content.push(Line::styled("No matches", theme.muted_style()));
    }
    let wrapped: Vec<Line<'static>> = content
        .into_iter()
        .flat_map(|line| {
            markdown::wrap_line(line, inner_width, WrapMode::Word, &[Span::raw("    ")])
        })
        .collect();
    let max_height = area.height.saturating_sub(2).max(5);
    let desired = u16::try_from(wrapped.len() + 2).unwrap_or(u16::MAX);
    let height = desired.min(max_height).max(5);
    let rect = centered_rect(area, width, height);
    frame.render_widget(Clear, rect);
    let block = modal_block(
        if let Some(filter) = filter {
            let tail = file_paths::tail(&filter.query, inner_width.saturating_sub(16));
            format!("Find help · {tail}▏")
        } else if let Some(menu) = browser {
            if inner_width >= 48 {
                format!(
                    "Keys · ← {} → · {}",
                    menu.label(),
                    if menu.detailed { "Details" } else { "Compact" }
                )
            } else {
                format!("← {} →", menu.label())
            }
        } else if leader {
            format!("{} shortcuts · Esc close", state.leader_label())
        } else {
            "help · keymap & commands · Press Esc to close".to_owned()
        },
        theme.accent,
        theme,
    );
    let inner = block.inner(rect);
    if inner.height == 0 || inner.width == 0 {
        return None;
    }
    let rows = usize::from(inner.height);
    let max = wrapped.len().saturating_sub(rows);
    let offset = state.help_scroll.offset.min(max);
    let action = if filter.is_some() {
        "Esc back"
    } else if browser.is_some() {
        "Tab help"
    } else if inner.width >= 72 {
        "/ Find · Tab browse keys"
    } else {
        "/ Find"
    };
    let hint = if filter.is_none() && browser.is_some() {
        let range = if max == 0 {
            String::new()
        } else {
            format!(" · {}–{}/{}", offset + 1, offset + rows, wrapped.len())
        };
        if inner.width >= 64 {
            format!(" Tab help · / Find · Space layout · ←→ group{range} ")
        } else if inner.width >= 42 {
            format!(" Tab help · / Find · Space layout{range} ")
        } else {
            " Tab help · / · Space layout ".to_owned()
        }
    } else if max > 0 {
        let range = format!("{}–{} / {}", offset + 1, offset + rows, wrapped.len());
        let hint = if inner.width >= 54 {
            " · ↑↓ PgUp PgDn Home End"
        } else {
            " · ↑↓"
        };
        format!(" {action} · {range}{hint} ")
    } else if filter.is_some() {
        " Esc back · Ctrl+U clear ".to_owned()
    } else {
        " / Find ".to_owned()
    };
    let block = block.title_bottom(Line::styled(hint, theme.muted_style()));
    frame.render_widget(block, rect);
    let visible: Vec<_> = wrapped.into_iter().skip(offset).take(rows).collect();
    frame.render_widget(Paragraph::new(Text::from(visible)), inner);
    Some(HelpScroll {
        leader,
        browser,
        offset,
        max,
        page: rows.saturating_sub(1).max(1),
    })
}

fn permission_bounds(area: Rect, expanded: bool) -> Rect {
    if expanded {
        area
    } else {
        centered_rect(
            area,
            area.width.saturating_sub(6).clamp(40, 82),
            area.height.saturating_sub(2).max(5),
        )
    }
}

fn permission_shortcuts(
    width: u16,
    expanded: bool,
    offset: usize,
    max: usize,
    key: Option<&str>,
) -> Line<'static> {
    let toggle = match key {
        Some(key) if expanded => format!("{key} Restore"),
        Some(key) => format!("{key} Full screen"),
        None => "Esc Deny".to_owned(),
    };
    let short = key.unwrap_or("Esc Deny");
    let available = usize::from(width.saturating_sub(2));
    if max > 0 {
        let range = format!("{}/{}", offset + 1, max + 1);
        for hint in [
            format!(" ↑↓ PgUp/Dn {range} · {toggle} "),
            format!(" PgUp/Dn {range} · {short} "),
            format!(" PgUp/Dn · {short} "),
        ] {
            let line = Line::raw(hint);
            if line.width() <= available {
                return line;
            }
        }
    }
    Line::raw(format!(" {toggle} "))
}

fn render_permission_modal(
    frame: &mut Frame,
    area: Rect,
    modal: &PermissionModal,
    state: &AppState,
    theme: &Theme,
) -> Option<PermissionViewport> {
    if state.focused_question().is_some() || state.pending_secret.is_some() {
        return None;
    }
    let jobs = matches!(state.overlay, Overlay::Jobs(_));
    let too_small = area.width < 26 || area.height < 8;
    if !state.permission_current() || (too_small && !jobs) {
        frame.render_widget(Clear, area);
        let hint = if state.previewing_rule() {
            "Esc Back"
        } else if too_small {
            "Resize to review · Esc denies"
        } else {
            "Permission changed · Esc denies"
        };
        frame.render_widget(Paragraph::new(hint).style(theme.base()), area);
        return None;
    }
    let delegated = state.session_id != Some(modal.request.session_id);
    let allow_always = state.user_shell != UserShell::Running
        && !matches!(state.overlay, Overlay::Excerpt(_) | Overlay::Jobs(_));
    let expanded = state.permission_fullscreen();
    let fullscreen_key = state.keymap.permission_hint();
    let chrome = compact_prompts::Chrome::new(state, area);
    let bounds = if chrome.compact() {
        area
    } else {
        permission_bounds(area, expanded)
    };
    let width = bounds.width;
    let inner_width = usize::from(width.saturating_sub(2)).max(1);
    if state.previewing_rule() {
        return Some(permission_rule::draw(
            frame,
            area,
            bounds,
            state,
            &modal.request,
            theme,
            chrome,
        ));
    }
    let content = permission_content(
        &modal.request,
        modal.answered,
        inner_width,
        allow_always,
        theme,
        chrome,
    );
    if jobs && (too_small || content.len() > usize::from(bounds.height.saturating_sub(2))) {
        frame.render_widget(Clear, area);
        let mut hint = "Enlarge to review shell permission. Esc denies.".to_owned();
        if let Some(key) = fullscreen_key
            .as_deref()
            .filter(|_| !expanded && !too_small && modal.answered.is_none())
        {
            hint.push_str(&format!("\n{key} Full screen"));
        }
        frame.render_widget(
            Paragraph::new(hint)
                .wrap(ratatui::widgets::Wrap { trim: true })
                .style(theme.base()),
            area,
        );
        return None;
    }
    let desired = u16::try_from(content.len() + 2).unwrap_or(u16::MAX);
    let rect = if expanded {
        bounds
    } else {
        centered_rect(area, width, desired.min(bounds.height).max(5))
    };
    frame.render_widget(Clear, rect);
    let mut title = if delegated {
        format!(
            "subagent permission · {}",
            &modal.request.session_id.to_string()[..8]
        )
    } else {
        "permission required".to_owned()
    };
    // Approval controls stay at the bottom even while reading a long
    // target, shell command or multi-line file proposal.
    let buttons = if modal.answered.is_some() {
        1
    } else {
        2 + usize::from(
            allow_always && !requires_one_time_consent(modal.request.action, &modal.request.target),
        )
    };
    if state.permission_stop_request() == Some(modal.request.id) {
        // Reserve two border cells and the two-cell title decoration.
        // Drop the separator before shortening the permission heading.
        let room = usize::from(rect.width.saturating_sub(4));
        let stop = " Ctrl+C Stop";
        if Span::raw(title.as_str()).width() + stop.len() > room {
            title = "Access".into();
        }
        if Span::raw(title.as_str()).width() + 2 + stop.len() <= room {
            title.push_str(" ·");
        }
        title.push_str(stop);
    }
    if state.reviewing_child_access() && modal.answered.is_none() && rect.width >= 55 {
        title.push_str(" · Ctrl+G back");
    }
    waiting_hint(state, &mut title, usize::from(rect.width.saturating_sub(2)));
    let mut block = chrome.block(title, theme.warning, theme);
    let inner = block.inner(rect);
    let rows = usize::from(inner.height).saturating_sub(buttons);
    if rows == 0 || inner.width == 0 {
        return None;
    }
    let split = content.len().saturating_sub(buttons);
    let max = split.saturating_sub(rows);
    let id = modal.request.id;
    let full_review = requires_full_review(&modal.request);
    let previous = state
        .permission_view
        .filter(|v| v.id == id && (!full_review || v.width == inner.width));
    let anchor = previous.map(|v| (v.offset, v.max)).or_else(|| {
        if full_review {
            None
        } else {
            state.permission_anchor()
        }
    });
    let offset = anchor.map_or(0, |(offset, limit)| {
        // Keep the end of the review anchored across a narrower resize.
        if limit > 0 && offset == limit {
            max
        } else {
            offset.min(max)
        }
    });
    use super::state::permission::Choice;
    // An arrow can only be offered when the entire ordinary request
    // and every possible choice are on screen at the same time.
    let menu = if buttons == 3
        && max == 0
        && !full_review
        && inner_width >= 38
        && content[..split]
            .iter()
            .all(|line| line.width() <= inner_width)
    {
        state.permission_menu(frame.area().as_size())
    } else {
        None
    };
    let choice = menu.and_then(|m| m.choice);
    let confirm = choice == Some(Choice::Confirm);
    let mut step_reads = false;
    if modal.answered.is_none() {
        let mut shortcuts = if confirm {
            Line::raw(" S Save and run · Esc Back ")
        } else if choice.is_some() {
            Line::raw(" ← → Select · Enter Choose ")
        } else {
            permission_shortcuts(rect.width, expanded, offset, max, fullscreen_key.as_deref())
        };
        if confirm && state.offers_rule_preview() && shortcuts.width() + 17 <= inner_width {
            shortcuts.push_span("· P Preview rule ");
        }
        if !confirm && state.offers_note() {
            for hint in ["· R Deny with note ", "· R Note "] {
                if shortcuts.width() + hint.len() <= usize::from(rect.width.saturating_sub(2)) {
                    shortcuts.push_span(hint);
                    break;
                }
            }
        }
        if menu.is_some() && choice.is_none() && shortcuts.width() + 13 <= inner_width {
            shortcuts.push_span("· ← → Select ");
        }
        if chrome.compact() {
            if menu.is_some() && choice.is_none() {
                let key = fullscreen_key.as_deref().unwrap_or("Esc Deny");
                shortcuts = Line::raw(format!(" {key} | R Note | < > Select "));
            } else {
                shortcuts = Line::raw(chrome.label(&shortcuts.to_string()));
            }
        }
        let batch = "· B Deny step reads ";
        if menu.is_some()
            && choice.is_none()
            && shortcuts.width() + Span::raw(batch).width() <= inner_width
            && state.offers_step_reads()
        {
            shortcuts.push_span(batch);
            step_reads = true;
        }
        block = block.title_bottom(shortcuts.style(Style::new().fg(theme.warning)));
    }
    frame.render_widget(block, rect);
    let mut lines = content;
    let mut controls = lines.split_off(split);
    if buttons == 3 && state.offers_rule_preview() {
        let detail = if inner_width >= 50 {
            "in this project | P Preview rule"
        } else if inner_width >= 32 {
            "P Preview rule"
        } else {
            "P Rule"
        };
        if let Some(span) = controls.get_mut(1).and_then(|line| line.spans.last_mut()) {
            span.content = detail.into();
        }
    }
    // Scrolling to the end can skip a page. Count contiguous painted rows,
    // never a requested offset or an obscured/old layout.
    let mut reviewed = previous.map_or(0, |v| v.reviewed);
    if offset <= reviewed {
        reviewed = reviewed.max(offset.saturating_add(rows));
    }
    let review_complete = !full_review || reviewed >= split;
    if !review_complete && modal.answered.is_none() {
        if let Some(allow) = controls.first_mut() {
            let hint = if offset > reviewed {
                "Home to review"
            } else {
                "PgDn to review"
            };
            *allow = Line::styled(hint, Style::new().fg(theme.warning));
        }
    }
    if let Some(selected) = choice {
        if confirm {
            controls = vec![
                Line::styled(
                    "Always allow this target here?",
                    Style::new().fg(theme.warning).add_modifier(Modifier::BOLD),
                ),
                Line::raw("This saves a project rule."),
                Line::raw("Future matches can run without asking."),
            ];
        } else {
            for (line, option) in
                controls
                    .iter_mut()
                    .zip([Choice::Once, Choice::Always, Choice::Deny])
            {
                if selected == option {
                    line.spans.insert(0, Span::styled(">", theme.keycap()));
                    *line =
                        std::mem::take(line).style(Style::new().add_modifier(Modifier::REVERSED));
                }
            }
        }
    }
    // Enable pointer input only when the entire ordinary request and both
    // choices are visible together. Keyboard review still works on long text.
    let choices = if max == 0
        && choice.is_none()
        && review_complete
        && state.offers_permission_click()
        && lines.iter().all(|line| line.width() <= inner_width)
    {
        permission_choices(frame.area().as_size(), inner, &mut controls)
    } else {
        None
    };
    let press = previous
        .filter(|p| choices.is_some() && p.choices == choices && p.offset == offset && p.max == max)
        .and_then(|p| p.press);
    let mut visible = lines
        .into_iter()
        .skip(offset)
        .take(rows)
        .collect::<Vec<_>>();
    // Keep the approval keys anchored at the foot of the expanded view.
    visible.resize_with(rows, Line::default);
    visible.extend(controls);
    frame.render_widget(Paragraph::new(Text::from(visible)), inner);
    Some(PermissionViewport {
        id,
        menu,
        step_reads,
        choices,
        press,
        width: inner.width,
        reviewed,
        review_complete,
        offset,
        max,
        page: rows.saturating_sub(1).max(1),
    })
}

pub(super) fn requires_full_review(request: &PermissionRequest) -> bool {
    match request.action {
        PermissionAction::Subagent => request.target.starts_with("session://"),
        // The engine checks the exact scheme and both separator forms.
        // History reads are also one-time but keep their usual prompt.
        PermissionAction::Read => {
            request.target.starts_with("mcp-skill:")
                && requires_one_time_consent(request.action, &request.target)
        }
        _ => false,
    }
}

pub(super) fn file_proposal(request: &PermissionRequest) -> bool {
    request.action == PermissionAction::Edit
        && request
            .description
            .as_deref()
            .is_some_and(|text| text.starts_with("Proposed file change · "))
}

// Keep a short basename intact on the last row without adding a row
// or losing spaces at a wrap. The target may include wide graphemes.
fn permission_path(path: &str, width: usize, style: Style) -> Vec<Line<'static>> {
    let columns = width.saturating_sub(2).max(1);
    let mut rows = markdown::wrap_ranges(path, columns, WrapMode::Hard);
    if let ([.., previous, last], Some(slash)) = (rows.as_mut_slice(), path.rfind('/')) {
        let split = slash + 1;
        if previous.start < split
            && split < last.start
            && Span::raw(&path[split..]).width() <= columns
            && Span::raw(&path[slash..])
                .styled_graphemes(Style::new())
                .next()
                .is_some_and(|glyph| glyph.symbol == "/")
        {
            previous.end = split;
            last.start = split;
        }
    }
    rows.into_iter()
        .map(|r| {
            Line::from(vec![
                Span::raw("  "),
                Span::styled(path[r].to_owned(), style),
            ])
        })
        .collect()
}

/// Build the wrapped lines shown inside the permission modal. Exposed for
/// tests of the modal content without a frame.
pub fn permission_modal_lines(
    request: &PermissionRequest,
    answered: Option<PermissionDecision>,
    inner_width: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    permission_content(
        request,
        answered,
        inner_width,
        true,
        theme,
        Default::default(),
    )
}

fn permission_content(
    request: &PermissionRequest,
    answered: Option<PermissionDecision>,
    inner_width: usize,
    allow_always: bool,
    theme: &Theme,
    chrome: compact_prompts::Chrome,
) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let action = request.action;
    let action_color = match action {
        PermissionAction::Edit => theme.accent,
        PermissionAction::Shell => theme.warning,
        PermissionAction::Read | PermissionAction::Glob | PermissionAction::Grep => theme.secondary,
        PermissionAction::Webfetch => theme.user,
        PermissionAction::Subagent => theme.explore,
        PermissionAction::Mcp => theme.user,
        PermissionAction::Browser => theme.accent,
    };
    lines.push(Line::from(vec![
        Span::styled("action  ", Style::new().fg(theme.muted)),
        Span::styled(
            format!(" {} ", action.as_str().to_uppercase()),
            Style::new()
                .bg(action_color)
                .fg(theme.ink)
                .add_modifier(Modifier::BOLD),
        ),
    ]));
    if !chrome.compact() {
        lines.push(Line::default());
    }
    lines.push(Line::from(Span::styled(
        "target",
        Style::new().fg(theme.muted).add_modifier(Modifier::BOLD),
    )));
    let target_style = Style::new().fg(theme.text).add_modifier(Modifier::BOLD);
    if matches!(action, PermissionAction::Read | PermissionAction::Edit)
        && !request.target.chars().any(char::is_control)
    {
        lines.extend(permission_path(&request.target, inner_width, target_style));
    } else {
        lines.extend(render_text_block(
            &request.target,
            inner_width,
            target_style,
            &[Span::raw("  ")],
        ));
    }
    if let Some(description) = &request.description {
        if !description.trim().is_empty() {
            if !chrome.compact() {
                lines.push(Line::default());
            }
            if file_proposal(request) {
                lines.extend(proposal::lines(description, inner_width, theme));
                lines.extend(render_text_block(
                    "Submitted text before matching and formatting.",
                    inner_width,
                    Style::new().fg(theme.muted),
                    &[Span::raw("  ")],
                ));
            } else {
                lines.push(Line::from(Span::styled(
                    "description",
                    Style::new().fg(theme.muted).add_modifier(Modifier::BOLD),
                )));
                lines.extend(render_text_block(
                    description,
                    inner_width,
                    Style::new().fg(theme.muted),
                    &[Span::raw("  ")],
                ));
            }
        }
    }
    if !chrome.compact() {
        lines.push(Line::default());
    }
    match answered {
        Some(decision) => {
            let (text, color) = match decision {
                PermissionDecision::Allow => ("answered: allow once — closing…", theme.success),
                PermissionDecision::AllowAlways => {
                    ("answered: allow always — closing…", theme.secondary)
                }
                PermissionDecision::Deny => ("answered: deny — closing…", theme.error),
            };
            lines.push(Line::from(Span::styled(
                format!("  {}", chrome.label(text)),
                Style::new().fg(color).add_modifier(Modifier::BOLD),
            )));
        }
        None => {
            lines.push(permission_choice_line(
                "y",
                "allow once",
                "run this action only",
                theme.success,
                theme,
            ));
            if allow_always && !requires_one_time_consent(action, &request.target) {
                lines.push(permission_choice_line(
                    "a",
                    "allow always",
                    "always allow this target in the project",
                    theme.secondary,
                    theme,
                ));
            }
            lines.push(permission_choice_line(
                "n / Esc",
                "deny",
                "block this action",
                theme.error,
                theme,
            ));
        }
    }
    lines
}

fn permission_choices(
    screen: ratatui::layout::Size,
    inner: Rect,
    controls: &mut [Line<'_>],
) -> Option<super::state::PermissionChoices> {
    let count = u16::try_from(controls.len()).ok()?;
    let [once, .., deny] = controls else {
        return None;
    };
    // Only the keycap and label are interactive. Do not derive targets from
    // text in the body of a tool request.
    let hit = |line: &Line<'_>, row| {
        let [key, space, label, ..] = line.spans.as_slice() else {
            return None;
        };
        let width = u16::try_from(
            key.width() + space.width() + Span::raw(label.content.trim_end()).width(),
        )
        .ok()?;
        (width <= inner.width).then_some(Rect::new(inner.x, row, width, 1))
    };
    let choices = super::state::PermissionChoices {
        screen,
        once: hit(once, inner.bottom().checked_sub(count)?)?,
        deny: hit(deny, inner.bottom().checked_sub(1)?)?,
    };
    for control in [once, deny] {
        if let Some(label) = control.spans.get_mut(2) {
            label.style = label.style.add_modifier(Modifier::UNDERLINED);
        }
    }
    Some(choices)
}

fn permission_choice_line(
    key: &str,
    label: &str,
    detail: &str,
    color: Color,
    theme: &Theme,
) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            format!(" {key} "),
            Style::new()
                .bg(theme.surface_alt)
                .fg(color)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(
            format!("{label:<13}"),
            Style::new().fg(color).add_modifier(Modifier::BOLD),
        ),
        Span::styled(detail.to_owned(), Style::new().fg(theme.muted)),
    ])
}

// ---------------------------------------------------------------------------
// T111 masked write-only secret prompt
// ---------------------------------------------------------------------------

/// Render the active masked secret prompt as a centered Copper Tide modal.
/// The typed value is **never** drawn: only one `•` per character (plus a
/// cursor block) appears, and the modal is dropped on close so the next frame
/// cannot contain the value. Long masks are truncated with an ellipsis; the
/// reason and helper text wrap to the modal width.
fn render_secret_modal(
    frame: &mut Frame,
    area: Rect,
    modal: &SecretModal,
    state: &AppState,
    theme: &Theme,
) -> bool {
    let pending_count = 1 + state.secret_backlog.len();
    if area.width < 12 || area.height < 5 {
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new("Resize · Esc skips").style(theme.base()),
            area,
        );
        return false;
    }
    let width = area.width.saturating_sub(4).clamp(24, 88).min(area.width);
    let inner_width = usize::from(width.saturating_sub(2)).max(1);
    let (content, focus) = secret_modal_layout(modal, inner_width, theme, pending_count);
    let max_height = area.height.saturating_sub(2).max(4).min(area.height);
    let desired = u16::try_from(content.len() + 2).unwrap_or(u16::MAX);
    let height = desired.min(max_height).max(4.min(area.height));
    let rect = centered_rect(area, width, height);
    frame.render_widget(Clear, rect);

    let visible_height = usize::from(height.saturating_sub(2)).max(1);
    // Scroll-to-focus on short/narrow screens: keep the masked field and any
    // inline error visible even when a long reason wraps past the modal.
    let offset = if content.len() <= visible_height {
        0
    } else {
        let (focus_start, focus_end) = focus;
        let mut offset = focus_end.saturating_sub(visible_height);
        if focus_start < offset {
            offset = focus_start;
        }
        offset.min(content.len().saturating_sub(visible_height))
    };
    let more_above = offset > 0;
    let more_below = offset + visible_height < content.len();
    let mut title = "secret · Request secret".to_owned();
    if pending_count > 1 && state.pending_permission.is_none() && state.question_backlog.is_empty()
    {
        title.push_str(&format!(" · {pending_count} pending"));
    }
    match (more_above, more_below) {
        (true, true) => title.push_str(" · ▲▼"),
        (true, false) => title.push_str(" · ▲"),
        (false, true) => title.push_str(" · ▼"),
        (false, false) => {}
    }
    if pending_count == 1
        || state.pending_permission.is_some()
        || !state.question_backlog.is_empty()
    {
        waiting_hint(state, &mut title, inner_width);
    }
    // Scrolling keeps the editor usable on a small screen, but cannot
    // authorize a write with a hidden name, reason or destination scope.
    let visible_review = !more_above
        && !more_below
        && !modal.submitting
        && content.iter().all(|line| line.width() <= inner_width);
    let mut block = modal_block(title, theme.accent, theme);
    if !modal.submitting {
        let hint = if visible_review {
            "Enter save · Esc skip"
        } else {
            "Resize · Esc skip"
        };
        block = block.title_bottom(Line::styled(hint, Style::new().fg(theme.warning)));
    }
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    if inner.height == 0 || inner.width == 0 {
        return false;
    }
    let visible: Vec<Line<'static>> = content
        .into_iter()
        .skip(offset)
        .take(usize::from(inner.height))
        .collect();
    frame.render_widget(Paragraph::new(Text::from(visible)), inner);
    visible_review
}

/// Build the lines shown inside the masked secret modal. Exposed for
/// state/render tests that inspect the prompt content without a frame. The
/// typed value appears only as bullets (`SecretModal::masked`), never raw.
pub fn secret_modal_lines(
    modal: &SecretModal,
    inner_width: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    secret_modal_layout(modal, inner_width, theme, 1).0
}

/// Layout result: the full wrapped content and the inclusive/exclusive line
/// span of the masked value field + inline error that must stay visible.
fn secret_modal_layout(
    modal: &SecretModal,
    inner_width: usize,
    theme: &Theme,
    pending_count: usize,
) -> (Vec<Line<'static>>, (usize, usize)) {
    let width = inner_width.max(1);
    let label_style = Style::new().fg(theme.muted);
    let mut lines: Vec<Line<'static>> = Vec::new();

    // Badge: this prompt is a write-only secret entry, never echoed to the model.
    lines.push(Line::from(vec![
        Span::styled(" ", Style::new()),
        Span::styled(
            " SECRET REQUEST ",
            Style::new()
                .bg(theme.accent)
                .fg(theme.ink)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("  masked · write-only", Style::new().fg(theme.muted)),
    ]));
    if pending_count > 1 {
        lines.push(Line::from(Span::styled(
            format!("  {pending_count} pending secret requests — oldest shown first"),
            Style::new().fg(theme.muted),
        )));
    }
    lines.push(Line::default());

    // Secret name (mono-style accent label) + reason + scope.
    lines.extend(render_text_block(
        &modal.name,
        width,
        Style::new()
            .fg(theme.accent_soft)
            .add_modifier(Modifier::BOLD),
        &[Span::styled("  Name    ", label_style)],
    ));
    if let Some(reason) = &modal.reason {
        lines.extend(render_text_block(
            reason,
            width,
            Style::new().fg(theme.text),
            &[Span::styled("  Reason  ", label_style)],
        ));
    }

    let marker = |selected: bool| {
        if selected {
            Span::styled(
                "◉ ",
                Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
            )
        } else {
            Span::styled("○ ", Style::new().fg(theme.muted))
        }
    };
    let option_style = |selected: bool| {
        if selected {
            Style::new().fg(theme.text).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(theme.muted)
        }
    };
    let project_selected =
        modal.scope == opencode_integrations::env_secrets::EnvSecretScope::Project;
    let global_selected = !project_selected;
    let mut scope_spans = vec![Span::styled("  Scope   ", label_style)];
    scope_spans.push(marker(project_selected));
    scope_spans.push(Span::styled("Project", option_style(project_selected)));
    scope_spans.push(Span::styled("   ", label_style));
    scope_spans.push(marker(global_selected));
    scope_spans.push(Span::styled("Global", option_style(global_selected)));
    if modal.scope_changed() {
        let requested = match modal.requested_scope {
            opencode_integrations::env_secrets::EnvSecretScope::Project => "project",
            opencode_integrations::env_secrets::EnvSecretScope::Global => "global",
        };
        scope_spans.push(Span::styled(
            format!("  (requested: {requested})"),
            Style::new().fg(theme.muted),
        ));
    }
    lines.push(Line::from(scope_spans));
    lines.push(Line::from(Span::styled(
        "           Tab / ← → switches the save scope",
        Style::new().fg(theme.muted),
    )));
    lines.push(Line::default());

    // Masked value field: one bullet per typed character, never the raw bytes.
    let value_line = lines.len();
    let prefix_width = 11usize;
    let available = width.saturating_sub(prefix_width + 1).max(1);
    let placeholder = "Type the secret…";
    let count = modal.masked_len();
    let suffix = if count > available {
        format!("  ({count} chars)")
    } else {
        String::new()
    };
    let mask = if modal.value.is_empty() {
        truncate_display(placeholder, available)
    } else {
        truncate_display(&modal.masked(), available.saturating_sub(suffix.len()))
    };
    let mask_style = if modal.value.is_empty() {
        Style::new().fg(theme.muted)
    } else {
        Style::new().fg(theme.text).add_modifier(Modifier::BOLD)
    };
    let mut value_spans = vec![Span::styled("  Value   ", label_style)];
    value_spans.push(Span::styled(mask, mask_style));
    if !modal.submitting {
        value_spans.push(Span::styled(
            "▌",
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ));
    }
    if !suffix.is_empty() {
        value_spans.push(Span::styled(suffix, Style::new().fg(theme.muted)));
    }
    lines.push(Line::from(value_spans));

    lines.extend(render_text_block(
        "Saved to the local secret store. The model only sees that it was set.",
        width,
        Style::new().fg(theme.muted),
        &[Span::styled("  ", label_style)],
    ));

    // The masked value field (and any error directly under it) is the focus
    // span that scroll-to-focus keeps visible on short terminals.
    let focus_start = value_line;
    let mut focus_end = lines.len();
    if let Some(error) = &modal.error {
        lines.push(Line::default());
        lines.extend(render_text_block(
            error,
            width,
            Style::new().fg(theme.error).add_modifier(Modifier::BOLD),
            &[
                Span::styled("  ", Style::new()),
                Span::styled(
                    "! ",
                    Style::new().fg(theme.error).add_modifier(Modifier::BOLD),
                ),
            ],
        ));
        focus_end = lines.len();
    }

    if modal.submitting {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            "  Saving the secret…",
            Style::new().fg(theme.muted),
        )));
    }
    (lines, (focus_start, focus_end))
}

// ---------------------------------------------------------------------------
// T101 ask-user question form
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum QuestionTarget {
    Tab(usize),
    Choice(usize),
}

/// Coordinates only. A repaint keeps a press only when both the request
/// viewport and the complete set of visible controls still match.
#[derive(Debug, Default)]
pub(super) struct QuestionPointer {
    area: Rect,
    targets: Vec<(Rect, QuestionTarget)>,
    pressed: Option<(u16, u16)>,
}

impl QuestionPointer {
    fn keep_press(&mut self, prior: Self) {
        if self.area == prior.area && self.targets == prior.targets {
            self.pressed = prior.pressed;
        }
    }

    pub(super) fn inside(&self, x: u16, y: u16) -> bool {
        self.area.contains(ratatui::layout::Position::new(x, y))
    }

    pub(super) fn target(&self, x: u16, y: u16) -> Option<QuestionTarget> {
        let point = ratatui::layout::Position::new(x, y);
        self.targets
            .iter()
            .find(|(rect, _)| rect.contains(point))
            .map(|(_, target)| *target)
    }

    pub(super) fn cancel(&mut self) {
        self.pressed = None;
    }
    pub(super) fn press(&mut self, x: u16, y: u16) {
        self.pressed = Some((x, y));
    }
    pub(super) fn release(&mut self, x: u16, y: u16) -> Option<QuestionTarget> {
        if self.pressed.take() != Some((x, y)) {
            return None;
        }
        self.target(x, y)
    }

    fn bind(
        &mut self,
        inner: Rect,
        visible: &[Line<'_>],
        offset: usize,
        tabs: Option<usize>,
        ranges: &[std::ops::Range<usize>],
    ) {
        self.area = inner;
        for (i, row) in visible.iter().enumerate() {
            let logical = offset + i;
            let y = inner.y + i as u16;
            // At narrow widths the count replaces the tabs. A count,
            // hidden labels and the Submit key hint are never targets.
            if logical == 0 && tabs == Some(row.spans.len()) {
                let mut x = inner.x;
                for (tab, span) in row.spans.iter().enumerate() {
                    let width = span.width() as u16;
                    self.targets
                        .push((Rect::new(x, y, width, 1), QuestionTarget::Tab(tab)));
                    x += width;
                }
                continue;
            }
            let Some(choice) = ranges
                .iter()
                .position(|range| range.start >= offset && range.contains(&logical))
            else {
                continue;
            };
            // Exclude padding, errors and descriptions whose label has
            // already scrolled out of view. Measure display cells, not bytes.
            let mut start = None;
            let mut x = inner.x;
            let mut end = x;
            for span in &row.spans {
                let width = span.width() as u16;
                let text = span.content.as_ref();
                if !text.trim().is_empty() {
                    start.get_or_insert(x + width - Span::raw(text.trim_start()).width() as u16);
                    end = x + Span::raw(text.trim_end()).width() as u16;
                }
                x += width;
            }
            if let Some(start) = start.filter(|start| *start < end) {
                self.targets.push((
                    Rect::new(start, y, end - start, 1),
                    QuestionTarget::Choice(choice),
                ));
            }
        }
    }
}

/// Render the active ask-user question form as a centered Copper Tide modal.
/// The body scrolls to keep the highlighted row visible when the terminal is
/// short; a `▲/▼ more` cue is appended to the title while content is clipped.
fn render_question_modal(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &Theme,
    pointer: &mut QuestionPointer,
) -> Option<QuestionPage> {
    let modal = state.focused_question()?;
    if area.width < 12 || area.height < 5 {
        return None;
    }
    let chrome = compact_prompts::Chrome::new(state, area);
    let width = if chrome.compact() {
        area.width.min(88)
    } else {
        area.width.saturating_sub(4).clamp(24, 88).min(area.width)
    };
    let inner_width = usize::from(width.saturating_sub(2)).max(1);
    let review = state.reviewing_questions();
    // The origin stays above the scrollable server-controlled text, with
    // exactly the same destination shown again on the submission page.
    let mut origin = Vec::new();
    let mut transport = "";
    if let Some(request) = &modal.mcp {
        use opencode_integrations::mcp::McpTransport;
        transport = match request.transport {
            McpTransport::Stdio => "stdio",
            McpTransport::StreamableHttp => "HTTP",
        };
        let source = Style::new().fg(theme.accent).add_modifier(Modifier::BOLD);
        for (label, value) in [("Server", &request.server), ("Tool", &request.tool)] {
            origin.extend(exact_answer_rows(
                &format!("{label}  {value}"),
                inner_width,
                source,
                &[],
            ));
        }
        origin.extend(render_text_block(
            "Answers go to this MCP server. Never enter secrets.",
            inner_width,
            Style::new().fg(theme.warning).add_modifier(Modifier::BOLD),
            &[],
        ));
    }
    let mut ranges = Vec::new();
    let (content, focus, required) = if review {
        let rows = question_review_lines(modal, inner_width, theme, chrome);
        let required = rows.len();
        (rows, (0, 1), required)
    } else {
        let (mut rows, mut focus, mut required) =
            question_modal_layout(modal, inner_width, theme, &mut ranges, chrome);
        if let Some(tab) = state.question_tab() {
            rows.insert(
                0,
                question_tabs_line(modal, tab, inner_width, theme, chrome),
            );
            for range in &mut ranges {
                range.start += 1;
                range.end += 1;
            }
            focus = (focus.0 + 1, focus.1 + 1);
            required += 1;
        }
        (rows, focus, required)
    };
    let max_height = if chrome.compact() {
        area.height
    } else {
        area.height.saturating_sub(2).max(4).min(area.height)
    };
    let fixed = u16::try_from(origin.len()).ok()?;
    let desired = u16::try_from(content.len() + origin.len() + 2).unwrap_or(u16::MAX);
    let height = desired.min(max_height).max(4.min(area.height));
    let rect = centered_rect(area, width, height);
    frame.render_widget(Clear, rect);

    if modal.mcp.is_some()
        && (height < fixed + 5
            || inner_width < 22
            || origin.iter().any(|line| line.width() > inner_width))
    {
        let block = chrome
            .block("MCP form".into(), theme.warning, theme)
            .title_bottom("Esc skip");
        let inner = block.inner(rect);
        frame.render_widget(block, rect);
        frame.render_widget(Paragraph::new("Resize to answer"), inner);
        return None;
    }
    let visible_height = usize::from(height.saturating_sub(2 + fixed)).max(1);
    let offset = if content.len() <= visible_height {
        0
    } else {
        let (focus_start, focus_end) = focus;
        let mut offset = focus_end.saturating_sub(visible_height);
        if focus_start < offset {
            offset = focus_start;
        }
        offset.min(content.len().saturating_sub(visible_height))
    };
    let mut page = state.question_layout(
        (inner_width, visible_height),
        content.len(),
        offset,
        required,
    )?;
    let offset = page.offset;
    let more_above = offset > 0;
    let more_below = offset + visible_height < content.len();
    let mut title = if review {
        "Review answers".to_owned()
    } else if inner_width >= 32 {
        format!("question · {}", modal.progress_label())
    } else {
        modal.progress_label()
    };
    if modal.mcp.is_some() {
        let stage = if review { "Review" } else { "Form" };
        title = format!("MCP {transport} · {stage}");
    }
    match (more_above, more_below) {
        (true, true) => title.push_str(" · ▲▼"),
        (true, false) => title.push_str(" · ▲"),
        (false, true) => title.push_str(" · ▼"),
        (false, false) => {}
    }

    page.child_permission = None;
    if let Some(request) = state.offered_child_access() {
        let hint = " · Ctrl+G permission";
        if Span::raw(title.as_str()).width() + Span::raw(hint).width() + 2 <= inner_width {
            title.push_str(hint);
            page.child_permission = Some(request);
        }
    }
    waiting_hint(state, &mut title, inner_width);
    let fits = inner_width >= 22
        && visible_height >= 3
        && required != 0
        && content.iter().all(|row| row.width() <= inner_width);
    if fits && !modal.submitting && (review || modal.choice_shortcuts()) {
        let mut add = |label: &str| {
            if 2 + title.chars().count() + 3 + label.chars().count() <= inner_width {
                title.push_str(" · ");
                title.push_str(label);
            }
        };
        if review {
            add("j/k scroll");
        } else {
            match modal.row_count().min(9) {
                _ if more_above || more_below => add("digits select"),
                0 => {}
                1 => add("1 select"),
                n => add(&format!("1–{n} select")),
            }
            add("j/k move");
        }
        if state.question_tab().is_some() {
            add("h/l fields");
        }
    }
    // One key can change the whole list only when every label and
    // description plus the shortcut itself are visible on this page.
    let all_hint = |clear| {
        if clear {
            "Space toggles · a clear choices · Enter to continue"
        } else {
            "Space toggles · a select all · Enter to continue"
        }
    };
    page.all_choices = modal.toggle_options_action().filter(|_| {
        fits && page.ready
            && !review
            && !more_above
            && !more_below
            && Span::raw(all_hint(true)).width() + 2 <= inner_width
    });
    let radio_hint;
    let hint = if modal.submitting {
        ""
    } else if !fits {
        "Resize to answer"
    } else if !page.ready && page.first > 0 {
        "PgUp to read"
    } else if !page.ready {
        "PgDn to read"
    } else if review && modal.drafts.iter().any(|d| !d.has_answer()) {
        "Enter fill missing"
    } else if review && modal.mcp.is_some() {
        if modal.drafts.last().is_some_and(|d| d.selected == [1]) {
            "Enter send · Esc skip"
        } else if inner_width >= 24 {
            "Enter decline · Esc skip"
        } else {
            "Enter decline"
        }
    } else if review {
        if inner_width >= 36 {
            "Enter submit · Tab revise · Esc skip"
        } else {
            "Enter submit"
        }
    } else if modal.questions.len() == 1
        && modal.mcp.is_none()
        && modal.choice_shortcuts()
        && modal.question().is_some_and(|question| {
            !question.multiple && modal.highlighted < question.options.len()
        })
    {
        // The marked draft can differ from the highlight. Name the actual
        // Enter target even on monochrome screens and after paging.
        let row = modal.highlighted + 1;
        radio_hint = match (more_above || more_below, inner_width) {
            (true, 27..) => format!("PgUp/PgDn · Enter submits {row}"),
            (true, _) => format!("PgUp/PgDn · Enter {row}"),
            (false, 26..) => format!("Enter submits {row} · Esc skip"),
            (false, _) => format!("Enter {row} · Esc skip"),
        };
        &radio_hint
    } else if more_above || more_below {
        "PgUp/PgDn · Enter"
    } else if let Some((_, clear)) = page.all_choices {
        all_hint(clear)
    } else if !modal.editing_custom
        && modal.question().is_some_and(|q| q.multiple)
        && inner_width >= 38
    {
        "Space toggles · Enter to continue"
    } else {
        "Enter to continue"
    };
    let block = chrome
        .block(title, theme.accent, theme)
        .title_bottom(chrome.label(hint));
    let mut inner = block.inner(rect);
    frame.render_widget(block, rect);
    if fixed != 0 {
        frame.render_widget(
            Paragraph::new(Text::from(origin)),
            Rect {
                height: fixed,
                ..inner
            },
        );
        inner.y += fixed;
        inner.height -= fixed;
    }
    if inner.height == 0 || inner.width == 0 {
        return None;
    }
    let visible: Vec<Line<'static>> = content
        .into_iter()
        .skip(offset)
        .take(usize::from(inner.height))
        .collect();
    // Number keys work without mouse capture. A partial description
    // scrolled past its first row has no visible number and cannot be picked.
    let rows = offset..offset + visible.len();
    page.numbered = std::array::from_fn(|index| {
        modal.choice_shortcuts()
            && ranges
                .get(index)
                .is_some_and(|range| !range.is_empty() && rows.contains(&range.start))
    });
    if fits && !modal.submitting && state.view.mouse_capture {
        let tabs = state.question_tab().map(|_| modal.questions.len() + 1);
        pointer.bind(inner, &visible, offset, tabs, &ranges);
    }
    frame.render_widget(Paragraph::new(Text::from(visible)), inner);
    (fits && !modal.submitting).then_some(page)
}

/// Keep every field identifiable even when its header would not fit.
fn question_tabs_line(
    modal: &QuestionModal,
    tab: usize,
    width: usize,
    theme: &Theme,
    chrome: compact_prompts::Chrome,
) -> Line<'static> {
    for labels in [true, false] {
        let mut spans = Vec::new();
        for (index, question) in modal.questions.iter().enumerate() {
            let check = if modal.drafts.get(index).is_some_and(|d| d.has_answer()) {
                chrome.choose("✓", "x")
            } else {
                chrome.choose("○", "o")
            };
            let number = (index + 1).to_string();
            let name = if let Some(header) = question.header.as_deref().filter(|_| labels) {
                format!("{number}. {header}")
            } else {
                number
            };
            let style = if tab == index {
                theme.keycap()
            } else {
                theme.muted_style()
            };
            spans.push(Span::styled(format!(" {name} {check} "), style));
        }
        let style = if tab == modal.questions.len() {
            theme.keycap()
        } else {
            theme.muted_style()
        };
        spans.push(Span::styled(" Submit ", style));
        let row = Line::from(spans);
        if row.width() <= width {
            return row;
        }
    }
    let complete = modal
        .drafts
        .iter()
        .filter(|draft| draft.has_answer())
        .count();
    Line::styled(
        chrome.label(&format!(
            "{complete}/{} done · Tab fields",
            modal.questions.len()
        )),
        theme.muted_style(),
    )
}

/// The broker trims the outside of a label or custom answer only. Keep
/// interior spaces and entire graphemes, including at visual row boundaries.
fn exact_answer_rows(
    text: &str,
    width: usize,
    style: Style,
    prefix: &[Span<'static>],
) -> Vec<Line<'static>> {
    let safe = markdown::sanitize(text);
    let indent = prefix.iter().map(Span::width).sum::<usize>();
    markdown::wrap_ranges(&safe, width.saturating_sub(indent), WrapMode::Word)
        .into_iter()
        .map(|range| {
            let mut spans = prefix.to_vec();
            spans.push(Span::styled(safe[range].to_owned(), style));
            Line::from(spans)
        })
        .collect()
}

/// The final page contains only the answers the tool will receive, with
/// their prompts and any selected option descriptions. Wrapping never
/// collapses the whitespace in a user's typed answer.
fn question_review_lines(
    modal: &QuestionModal,
    width: usize,
    theme: &Theme,
    chrome: compact_prompts::Chrome,
) -> Vec<Line<'static>> {
    let mut lines = vec![question_tabs_line(
        modal,
        modal.questions.len(),
        width,
        theme,
        chrome,
    )];
    if let Some(error) = modal.error.as_deref() {
        lines.extend(render_text_block(
            error,
            width,
            Style::new().fg(theme.error),
            &[],
        ));
    }
    for (index, (question, draft)) in modal.questions.iter().zip(&modal.drafts).enumerate() {
        if !chrome.compact() {
            lines.push(Line::default());
        }
        let prefix = [Span::styled(
            format!("{}. ", index + 1),
            theme.muted_style(),
        )];
        lines.extend(render_text_block(
            &question.question,
            width,
            Style::new().fg(theme.text).add_modifier(Modifier::BOLD),
            &prefix,
        ));
        if !draft.has_answer() {
            lines.push(Line::styled(
                "   Not answered",
                Style::new().fg(theme.warning),
            ));
        }
        for option in draft
            .selected
            .iter()
            .filter_map(|&i| question.options.get(i))
        {
            lines.extend(exact_answer_rows(
                &option.label,
                width,
                Style::new().fg(theme.accent_soft),
                &[Span::styled(
                    chrome.choose("   ✓ ", "   x "),
                    Style::new().fg(theme.accent),
                )],
            ));
            if let Some(detail) = option.description.as_deref() {
                lines.extend(render_text_block(
                    detail,
                    width,
                    theme.muted_style(),
                    &[Span::raw("     ")],
                ));
            }
        }
        if let Some(answer) = draft.custom_answer() {
            lines.push(Line::styled("   Other", theme.muted_style()));
            lines.extend(exact_answer_rows(
                &answer,
                width,
                Style::new().fg(theme.accent_soft),
                &[],
            ));
        }
    }
    lines
}

/// Build the lines shown inside the ask-user modal. Exposed for state/render
/// tests that inspect the form content without a frame.
pub fn question_modal_lines(
    modal: &QuestionModal,
    inner_width: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    question_modal_layout(
        modal,
        inner_width,
        theme,
        &mut Vec::new(),
        Default::default(),
    )
    .0
}

/// Layout result: the full wrapped content and the inclusive/exclusive line
/// span to keep focused and the last exclusive line of the proposed answer.
/// Review covers the question, any selected rows and the current choice.
fn question_modal_layout(
    modal: &QuestionModal,
    inner_width: usize,
    theme: &Theme,
    ranges: &mut Vec<std::ops::Range<usize>>,
    chrome: compact_prompts::Chrome,
) -> (Vec<Line<'static>>, (usize, usize), usize) {
    let width = inner_width.max(1);
    let mut lines: Vec<Line<'static>> = Vec::new();
    let Some(question) = modal.question() else {
        return (lines, (0, 0), 0);
    };
    let Some(draft) = modal.draft() else {
        return (lines, (0, 0), 0);
    };

    // Header badge (or a quiet QUESTION label) with a multi-select cue.
    match question.header.as_deref() {
        Some(header) if !header.trim().is_empty() => {
            let mut spans = vec![
                Span::styled(" ", Style::new()),
                Span::styled(
                    format!(" {} ", header.trim().to_uppercase()),
                    Style::new()
                        .bg(theme.accent)
                        .fg(theme.ink)
                        .add_modifier(Modifier::BOLD),
                ),
            ];
            if question.multiple {
                spans.push(Span::styled(
                    chrome.choose(
                        "  multi-select · Space toggles",
                        "  multi-select | Space toggles",
                    ),
                    Style::new().fg(theme.muted),
                ));
            }
            lines.push(Line::from(spans));
        }
        _ => {
            let mut spans = vec![Span::styled(
                " QUESTION",
                Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
            )];
            if question.multiple {
                spans.push(Span::styled(
                    chrome.choose(" · multi-select", " | multi-select"),
                    Style::new().fg(theme.muted),
                ));
            }
            lines.push(Line::from(spans));
        }
    }

    if let Some(header) = lines.pop() {
        lines.extend(markdown::wrap_line(header, width, WrapMode::Word, &[]));
    }

    // The question prompt wrapped under a copper rail; newlines are kept.
    lines.extend(render_text_block(
        &question.question,
        width,
        Style::new().fg(theme.text).add_modifier(Modifier::BOLD),
        &[Span::styled(
            chrome.choose("▎ ", "> "),
            Style::new().fg(theme.accent),
        )],
    ));

    // Inline validation error. It is inserted immediately above the currently
    // highlighted row (below) so scroll-to-focus keeps both the error and the
    // focused control visible even on a short terminal with many options.
    let error_lines: Vec<Line<'static>> = match &modal.error {
        Some(error) => {
            let mut out = render_text_block(
                error,
                width,
                Style::new().fg(theme.error).add_modifier(Modifier::BOLD),
                &[
                    Span::styled("  ", Style::new()),
                    Span::styled(
                        "! ",
                        Style::new().fg(theme.error).add_modifier(Modifier::BOLD),
                    ),
                ],
            );
            if !chrome.compact() {
                out.push(Line::default());
            }
            out
        }
        None => Vec::new(),
    };
    let mut error_inserted = error_lines.is_empty();
    if !chrome.compact() {
        lines.push(Line::default());
    }

    // Use the existing two-cell indent so wrapped labels, descriptions
    // and the custom editor keep their positions.
    let number = |index: usize| {
        if modal.choice_shortcuts() && index < 9 {
            Span::styled(format!("{} ", index + 1), Style::new().fg(theme.muted))
        } else {
            Span::raw("  ")
        }
    };
    let option_count = question.options.len();
    let custom_row = question.custom.then_some(option_count);
    let total_rows = option_count + usize::from(question.custom);
    let mut row_starts = vec![0usize; total_rows];
    let mut row_ends = vec![0usize; total_rows];

    for (index, option) in question.options.iter().enumerate() {
        let start = lines.len();
        let highlighted = modal.highlighted == index;
        if highlighted && !error_inserted {
            lines.extend(error_lines.iter().cloned());
            error_inserted = true;
        }
        let hit_start = lines.len();
        let selected = draft.selected.contains(&index);
        let marker = chrome.marker(question.multiple, selected);
        let marker_color = if selected || highlighted {
            theme.accent
        } else {
            theme.muted
        };
        let label_style = if highlighted || selected {
            Style::new().fg(theme.text).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(theme.text)
        };
        let prefix = [
            number(index),
            Span::styled(
                marker,
                Style::new().fg(marker_color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" ", Style::new()),
        ];
        let mut label_lines = exact_answer_rows(&option.label, width, label_style, &prefix);
        for (row, line) in label_lines.iter_mut().enumerate() {
            // A wrapped continuation must not advertise an offscreen key.
            if row > 0 {
                line.spans[0] = Span::raw("  ");
            }
            style_question_row(line, highlighted, width, theme);
        }
        lines.extend(label_lines);
        if let Some(description) = option.description.as_deref() {
            if !description.trim().is_empty() {
                let desc_style =
                    Style::new().fg(if highlighted { theme.text } else { theme.muted });
                let mut desc_lines = render_text_block(
                    description,
                    width,
                    desc_style,
                    &[Span::styled("      ", Style::new())],
                );
                for line in &mut desc_lines {
                    style_question_row(line, highlighted, width, theme);
                }
                lines.extend(desc_lines);
            }
        }
        ranges.push(hit_start..lines.len());
        row_starts[index] = start;
        row_ends[index] = lines.len();
    }

    let mut custom_preview = false;
    if let Some(other_index) = custom_row {
        let start = lines.len();
        let highlighted = modal.highlighted == other_index;
        if highlighted && !error_inserted {
            lines.extend(error_lines.iter().cloned());
            error_inserted = true;
        }
        let hit_start = lines.len();
        if modal.editing_custom {
            // Row title + a single-line text field with a visible caret. Long
            // input scrolls horizontally around the caret (unicode/wide safe).
            let mut title = Line::from(vec![
                Span::styled("  ", Style::new()),
                Span::styled(
                    chrome.choose("✎ ", "> "),
                    Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    chrome.choose("Other…", "Other:"),
                    Style::new().fg(theme.text).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    "  typing",
                    Style::new().fg(theme.muted).add_modifier(Modifier::ITALIC),
                ),
            ]);
            style_question_row(&mut title, true, width, theme);
            lines.push(title);

            let field_width = width.saturating_sub(4);
            let field_bg = Style::new().bg(theme.surface_alt);
            let text_style = field_bg.fg(theme.text);
            let caret_style = field_bg.fg(theme.accent).add_modifier(Modifier::BOLD);
            let placeholder_style = field_bg.fg(theme.muted).add_modifier(Modifier::ITALIC);
            let mut spans: Vec<Span<'static>> = vec![Span::styled("    ", Style::new())];
            if field_width == 0 {
                spans.push(Span::styled(chrome.choose("▏", "|"), caret_style));
            } else {
                let cursor = draft.cursor.min(draft.custom.len());
                let (start_char, end_char, leading, trailing) =
                    custom_window(&draft.custom, cursor, field_width);
                custom_preview = leading || trailing;
                if leading {
                    spans.push(Span::styled(
                        chrome.choose("…", "~"),
                        field_bg.fg(theme.muted),
                    ));
                }
                if cursor > start_char {
                    spans.push(Span::styled(
                        draft.custom[start_char..cursor].iter().collect::<String>(),
                        text_style,
                    ));
                }
                spans.push(Span::styled(chrome.choose("▏", "|"), caret_style));
                if draft.custom.is_empty() {
                    spans.push(Span::styled(
                        chrome.choose("Type your answer…", "Type your answer"),
                        placeholder_style,
                    ));
                } else if end_char > cursor {
                    spans.push(Span::styled(
                        draft.custom[cursor..end_char].iter().collect::<String>(),
                        text_style,
                    ));
                }
                if trailing {
                    spans.push(Span::styled(
                        chrome.choose("…", "~"),
                        field_bg.fg(theme.muted),
                    ));
                }
                let mut field = Line::from(spans);
                let padding = width.saturating_sub(field.width());
                if padding > 0 {
                    field
                        .spans
                        .push(Span::styled(" ".repeat(padding), field_bg));
                }
                lines.push(field);
            }
        } else {
            let custom_text = draft.custom_answer();
            let selected = custom_text.is_some();
            let marker = chrome.marker(question.multiple, selected);
            let marker_color = if selected || highlighted {
                theme.accent
            } else {
                theme.muted
            };
            let label_style = if highlighted {
                Style::new().fg(theme.text).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(theme.muted)
            };
            let row_line = Line::from(vec![
                number(other_index),
                Span::styled(
                    marker,
                    Style::new().fg(marker_color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(" ", Style::new()),
                Span::styled(chrome.choose("Other…", "Other:"), label_style),
                Span::styled(
                    "  type your own answer",
                    Style::new().fg(theme.muted).add_modifier(Modifier::ITALIC),
                ),
            ]);
            let mut row_lines = markdown::wrap_line(
                row_line,
                width,
                WrapMode::Word,
                &[Span::styled("      ", Style::new())],
            );
            for line in &mut row_lines {
                style_question_row(line, highlighted, width, theme);
            }
            lines.extend(row_lines);
            if let Some(text) = custom_text {
                let quoted = if chrome.compact() {
                    format!("\"{text}\"")
                } else {
                    format!("“{text}”")
                };
                let mut preview = exact_answer_rows(
                    &quoted,
                    width,
                    Style::new().fg(theme.accent_soft),
                    &[Span::styled("      ", Style::new())],
                );
                for line in &mut preview {
                    style_question_row(line, highlighted, width, theme);
                }
                lines.extend(preview);
            }
        }
        ranges.push(hit_start..lines.len());
        row_starts[other_index] = start;
        row_ends[other_index] = lines.len();
    }

    if !error_inserted {
        lines.extend(error_lines);
    }

    if modal.submitting {
        if !chrome.compact() {
            lines.push(Line::default());
        }
        lines.push(Line::from(Span::styled(
            chrome.choose("  submitting answer…", "  submitting answer..."),
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        )));
    }

    let focus_row = if modal.editing_custom {
        custom_row.unwrap_or(modal.highlighted)
    } else {
        modal.highlighted
    };
    let focus = row_starts
        .get(focus_row)
        .zip(row_ends.get(focus_row))
        .filter(|(start, end)| end > start)
        .map(|(start, end)| (*start, *end))
        .unwrap_or((0, lines.len()));
    let mut required = focus.1;
    for row in &draft.selected {
        if let Some(end) = row_ends.get(*row) {
            required = required.max(*end);
        }
    }
    if let Some(answer) = draft.custom_answer() {
        if let Some(end) = custom_row.and_then(|row| row_ends.get(row)) {
            required = required.max(*end);
        }
        if custom_preview {
            // Keep the horizontal caret window for editing. Review the exact
            // answer separately when that window needs ellipses.
            lines.push(Line::styled("  Full answer", Style::new().fg(theme.muted)));
            lines.extend(exact_answer_rows(
                &answer,
                width,
                Style::new().fg(theme.accent_soft),
                &[],
            ));
            required = lines.len();
        }
    }
    (lines, focus, required)
}

/// Pad and tint a highlighted question row to the full inner width.
fn style_question_row(line: &mut Line<'static>, highlighted: bool, width: usize, theme: &Theme) {
    if !highlighted {
        return;
    }
    let row_style = Style::new().bg(theme.selection_bg);
    line.style = line.style.patch(row_style);
    let padding = width.saturating_sub(line.width());
    if padding > 0 {
        line.spans
            .push(Span::styled(" ".repeat(padding), row_style));
    }
}

/// Visible character window `(start, end, leading_ellipsis, trailing_ellipsis)`
/// for the single-line Other… input, keeping the caret visible within
/// `available` display cells. Wide (CJK/emoji) characters are measured by
/// terminal display width so the field never overflows.
fn custom_window(chars: &[char], cursor: usize, available: usize) -> (usize, usize, bool, bool) {
    let cursor = cursor.min(chars.len());
    let available = available.max(3);
    // Reserve the caret plus a possible leading ellipsis, then take as many
    // characters to the left of the caret as fit.
    let left_budget = available.saturating_sub(2);
    let mut start = cursor;
    let mut left_width = 0usize;
    while start > 0 {
        let width = char_display_width(chars[start - 1]);
        if left_width + width > left_budget {
            break;
        }
        left_width += width;
        start -= 1;
    }
    let leading = start > 0;
    let remaining = available
        .saturating_sub(1) // caret
        .saturating_sub(left_width)
        .saturating_sub(usize::from(leading));
    let mut end = cursor;
    let mut right_width = 0usize;
    while end < chars.len() {
        let width = char_display_width(chars[end]);
        let reserve = usize::from(end + 1 < chars.len());
        if right_width + width + reserve > remaining {
            break;
        }
        right_width += width;
        end += 1;
    }
    let trailing = end < chars.len();
    (start, end, leading, trailing)
}
