//! Explicit terminal gestures only. Copying a directory additionally
//! requires a separate physical confirmation of its complete local path.
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind};

#[path = "clipboard_host/links.rs"]
mod links;

use super::{EditorField, Host, NoticeKind};
use crate::{
    runtime::aside::Guard,
    tui::{
        clipboard::{
            checked,
            selection::{ask_key, Action, ReplyHover},
            ChatCopy, DirectoryChoice, DirectoryCopy, DirectoryPointer, DirectorySource, Intent,
            Stamp, DIRECT,
        },
        display::TranscriptDisplay,
        export::VisibleText,
        find::{
            self,
            timeline::{
                actions::{Action as MessageAction, Route},
                Menu, Review, Source,
            },
        },
        keymap::Keymap,
        state::{CopyTarget, Overlay, TabAction, TranscriptEntry},
        tabs::{Destination, Link},
        workspace::{DirectoryId, WorkspaceAction, WorkspaceList},
    },
};
use uuid::Uuid;
use zeroize::Zeroizing;

const UNAVAILABLE: &str = "Folder unavailable or changed. Nothing copied.";
const NOT_REVEALED: &str = "Folder unavailable or changed. Nothing revealed.";

// A validated inline reference conceals only its two backticks. Check
// both the source and the displayed phrase before admitting a review.
fn safe_mention(guard: &Guard, text: &str, reply: bool) -> bool {
    guard.automatic(text)
        && (!reply
            || !text.contains('`')
            || guard.automatic(&Zeroizing::new(text.replace('`', ""))))
}

/// Returned only to the physical reader. Before launching it must check
/// that no input was queued while directory permissions were being checked.
pub(super) struct ReviewedFolder {
    review: Box<DirectoryCopy>,
    listing: super::directory::Listing,
}

const CHANGED: &str = "Chat changed or unavailable. Nothing copied.";

pub(super) struct CopyFrame {
    field: Box<EditorField>,
    entries: usize,
    screen: ratatui::layout::Size,
}

pub(super) struct CopyPrefix {
    frame: Box<CopyFrame>,
    at: std::time::Instant,
    keymap: Keymap,
    revision: (i64, u64),
    layout: (Option<usize>, bool),
    view: TranscriptDisplay,
    targets: Vec<(CopyTarget, Result<Stamp, &'static str>)>,
    ticket: Uuid,
}

impl CopyPrefix {
    pub(super) fn displaced(&self, host: &Host, key: KeyEvent) -> bool {
        self.keymap != host.state.keymap
            && (self.keymap.copy_suffix(key).is_some()
                || host.state.keymap.copy_suffix(key).is_some())
    }

    pub(super) fn recognizes(&self, host: &Host, key: KeyEvent) -> bool {
        host.state.leader_at == Some(self.at)
            && host.state.leader_pending()
            && key.kind == KeyEventKind::Press
            && self.keymap.copy_suffix(key).is_some()
    }

    fn validate(
        &self,
        host: &Host,
        target: CopyTarget,
    ) -> Result<(Zeroizing<String>, &Stamp), &'static str> {
        let state = &host.state;
        if !state.copy_shortcut_ready()
            || state.keymap != self.keymap
            || state.view != self.view
            || state.transcript.len() != self.frame.entries
            || (state.mini_replay, state.mini_quiet) != self.layout
            || host.options.mini_replay != state.mini_replay
            || !self.frame.field.current(host, false)
            || !host.history_input_ready()
            || !host.directory_policy_current()
        {
            return Err(CHANGED);
        }
        let stamp = self
            .targets
            .iter()
            .find(|(t, _)| *t == target)
            .ok_or(CHANGED)?
            .1
            .as_ref()
            .map_err(|reason| *reason)?;
        let guard = host.copy_guard()?;
        let text = checked(state, target, &guard)?;
        if !guard.automatic(&text)
            || target == CopyTarget::Chat && !guard.safe(&host.session_id.to_string())
        {
            return Err(crate::tui::clipboard::PRIVATE);
        }
        if !stamp.matches(&text)
            || host.runtime.repository.saved_search_revision().ok() != Some(self.revision)
        {
            return Err(CHANGED);
        }
        Ok((text, stamp))
    }
}

enum CopySurface {
    Composer,
    Timeline,
    ToolPage,
    TabPicker,
}

impl Host {
    // Another client can archive or move this chat while it is still
    // on screen. Check identity and the primary chat's archive state.
    pub(super) fn visible_copy_owner(&self, row: &super::SessionRecord) -> bool {
        if !self
            .state
            .tabs
            .find(row.id)
            .is_some_and(|tab| tab.owns(row))
        {
            return false;
        }
        let primary = row.parent_id.unwrap_or(row.id);
        self.runtime.repository.unarchived_session_owners(&[primary],false)
            .is_ok_and(|owners| matches!(owners.as_slice(), [(id,path,created)]
                if *id==primary && path==&row.workspace_path && (row.parent_id.is_some() || *created==row.created_at)))
    }

    fn clipboard_intent(
        &mut self,
        key: KeyEvent,
        target: CopyTarget,
    ) -> Result<Box<Intent>, &'static str> {
        let state = &mut self.state;
        let Some(intent) = state.composer.copy_intent.take() else {
            return Err(DIRECT);
        };
        if key.kind != KeyEventKind::Press
            || key.code != KeyCode::Enter
            || !key.modifiers.is_empty()
            || !intent.matches(target)
            || !state.composer.copy_origin()
            || Intent::current(state).as_ref() != Some(&intent)
        {
            return Err(DIRECT);
        }
        Ok(intent)
    }

    /// Capture the review marker only as the Timeline opens. Subsequent
    /// filtering and redraws must not silently renew a stale review.
    pub(super) fn bind_timeline(&mut self) {
        let Overlay::Navigation {
            owner,
            prompts_only: true,
            timeline: None,
            query,
            filter_rejected,
            ..
        } = &self.state.overlay
        else {
            return;
        };
        if *owner != (self.state.session_id, self.state.transcript_epoch)
            || self.state.session_id != Some(self.session_id)
            || self.state.workspace_root != self.runtime.workspace_root
        {
            self.state.close_overlay();
            return;
        }
        let query = query.clone();
        let rejected = *filter_rejected;
        let revision = self.timeline_revision();
        let guard = Guard::new(&self.runtime, &self.secret_store).ok();
        let menu = Menu::new(&self.state, revision, guard.as_ref());
        if let Overlay::Navigation { timeline, .. } = &mut self.state.overlay {
            *timeline = Some(Box::new(menu));
        }
        if rejected {
            return;
        }
        let hits = find::search(&self.state, true, &query, self.state.transcript_width);
        find::Selection::new(&hits, None).apply(&mut self.state);
    }

    fn timeline_revision(&self) -> Option<Uuid> {
        if !self.directory_owner()
            || !self.state.tabs.running.is_empty()
            || !self.live_tabs.is_empty()
            || self.active_clipboard.is_some()
        {
            return None;
        }
        let row = self.prompt_owner(self.session_id)?;
        self.runtime
            .repository
            .review_chat_revision(row.id, &self.runtime.workspace_key, row.created_at)
            .ok()?
    }

    pub(super) fn timeline_revision_current(&self) -> bool {
        self.state
            .timeline_menu()
            .and_then(|m| m.revision)
            .is_some_and(|revision| {
                self.runtime
                    .repository
                    .chat_window_review_matches(self.session_id, revision)
                    .is_ok_and(|valid| valid)
            })
    }

    pub(super) fn timeline_authorized(&self, source: &Source) -> bool {
        source.current(&self.state)
            && self.directory_owner()
            && self.directory_policy_current()
            && self
                .copy_guard_for(CopySurface::Timeline)
                .is_ok_and(|guard| guard.automatic(&source.text))
            && self.timeline_revision_current()
    }

    /// Only the physical gestures in the foreground menu arrive here.
    /// A selected list row alone is never a clipboard approval.
    pub(super) async fn timeline_from_key(
        &mut self,
        key: KeyEvent,
        send: impl AsyncFnOnce(&str) -> std::io::Result<&'static str>,
    ) -> bool {
        if !self.state.prompt_available() {
            return false;
        }
        // Snapshot the already reviewed row as this menu opens. A later
        // edit, navigation or partial paint must not grant a new choice.
        let restore = if key.code == KeyCode::Char('/')
            && key.modifiers.is_empty()
            && key.kind == KeyEventKind::Press
        {
            self.state
                .visible_timeline_review()
                .filter(|r| r.visible && r.page.complete() && r.can_search() && r.actions.is_none())
                .and_then(|r| r.source.restore_action(&self.state))
        } else {
            None
        };
        let choice = match self
            .state
            .timeline_menu_mut()
            .and_then(|menu| menu.review.as_mut())
            .map(|review| review.filter_key(key, restore))
        {
            Some(Route::Consumed) => return true,
            Some(Route::Choose(action)) => Some(action),
            _ => None,
        };
        let Some(menu) = self.state.timeline_menu() else {
            return false;
        };
        if menu.review.as_ref().is_some_and(|review| {
            review.rewind.is_some()
                || review.fork.is_none()
                    && review.source.message.is_some()
                    && matches!(key.code, KeyCode::Char('r' | 'R' | 'u' | 'U' | 'k' | 'K'))
        }) {
            return Box::pin(self.rewind_key(key)).await;
        }
        let open = menu.review.is_none() && key.code == KeyCode::Tab && key.modifiers.is_empty();
        let jump = choice == Some(MessageAction::Jump)
            || matches!(key.code, KeyCode::Char('j' | 'J'))
                && (key.modifiers.is_empty()
                    || key.modifiers == crossterm::event::KeyModifiers::SHIFT)
                && menu.review.as_ref().is_some_and(|r| {
                    r.fork.is_none() && r.source.message.is_some() && !r.paste_blocked
                });
        let fork = choice == Some(MessageAction::Fork)
            || matches!(key.code, KeyCode::Char('f' | 'F'))
                && (key.modifiers.is_empty()
                    || key.modifiers == crossterm::event::KeyModifiers::SHIFT)
                && menu
                    .review
                    .as_ref()
                    .is_some_and(|r| r.fork.is_none() && r.source.message.is_some());
        let confirm = menu.review.is_some() && DirectoryCopy::confirms(key);
        let rewind = choice.filter(|action| {
            matches!(
                action,
                MessageAction::Undo | MessageAction::KeepFiles | MessageAction::Rewind
            )
        });
        if !open
            && !jump
            && !fork
            && !confirm
            && rewind.is_none()
            && !matches!(choice, Some(MessageAction::Restore { .. }))
        {
            return false;
        }
        if key.kind != KeyEventKind::Press {
            return true;
        }
        let source = if open {
            menu.painted.as_ref()
        } else {
            menu.review
                .as_ref()
                .filter(|r| r.visible && r.page.complete())
                .map(|r| &r.source)
        };
        let Some(source) = source else {
            return true;
        };
        if !self.timeline_authorized(source) {
            self.state.close_overlay();
            self.state.push_notice(
                NoticeKind::Warning,
                "Timeline changed or unavailable. No action taken.",
            );
            return true;
        }
        if let Some(MessageAction::Restore { message, created }) = choice {
            let saved = source.restore_action(&self.state) == choice
                && self.prompt_owner(self.session_id).is_some_and(|owner| {
                    self.runtime
                        .repository
                        .matches_saved_prompt(&owner, message, created, &source.text)
                        .is_ok_and(|valid| valid)
                })
                && self.timeline_revision_current();
            let draft = saved.then(|| source.text.clone());
            self.state.close_overlay();
            self.state.suppress_repeat = true;
            if let Some(text) = draft {
                self.unsent_rewind_prompt(&text);
                self.state.picker_barrier = true;
            } else {
                self.state.push_notice(
                    NoticeKind::Warning,
                    "Could not restore that prompt. Your draft was kept.",
                );
            }
            return true;
        }
        if let Some(action) = rewind {
            let result = self.start_rewind_preview(source.clone(), action);
            self.state.suppress_repeat = true;
            if let Err(message) = result {
                self.state.close_overlay();
                self.state.push_notice(NoticeKind::Warning, message);
            }
            return true;
        }
        if jump {
            self.state.jump_to_entry(source.index);
            self.state.suppress_repeat = true;
            return true;
        }
        if fork {
            let picker = self.timeline_fork_picker(source);
            self.state.suppress_repeat = true;
            match picker {
                Ok(picker) => {
                    if let Some(review) = self
                        .state
                        .timeline_menu_mut()
                        .and_then(|m| m.review.as_mut())
                    {
                        review.fork = Some(picker);
                        review.visible = false;
                        review.paste_blocked = false;
                    }
                }
                Err(error) => {
                    self.state.close_overlay();
                    self.state.push_notice(NoticeKind::Warning, error);
                }
            }
            return true;
        }
        self.state.suppress_repeat = true;
        let Some(menu) = self.state.timeline_menu_mut() else {
            return true;
        };
        if open {
            menu.review = menu.painted.take().map(Review::new);
            return true;
        }
        let Some(review) = menu.review.take() else {
            return true;
        };
        self.state.close_overlay();
        if let Some(picker) = review.fork {
            Box::pin(self.confirm_timeline_fork(picker, &review.source)).await;
            return true;
        }
        let (kind, note) = match send(&review.source.text).await {
            Ok(note) => (NoticeKind::Info, note),
            Err(_) => (NoticeKind::Error, "Clipboard unavailable."),
        };
        self.state.push_notice(kind, note);
        true
    }

    // Called directly from the terminal, never through synthetic effects.
    // Do not clear the user's draft or persist a clipboard notice in the chat.
    pub(super) async fn tool_page_from_key(
        &mut self,
        key: KeyEvent,
        send: impl AsyncFnOnce(&str) -> std::io::Result<&'static str>,
    ) -> bool {
        let Overlay::ToolOutput(menu) = &self.state.overlay else {
            return false;
        };
        if !menu.copy_key(key) {
            return false;
        }
        let page = self
            .copy_guard_for(CopySurface::ToolPage)
            .and_then(|guard| menu.reviewed_page(&self.state, &guard));
        self.state.suppress_repeat = true;
        let note = match page {
            Ok(text) => send(&text).await.unwrap_or("Clipboard unavailable."),
            Err(_) => "Page unavailable or changed.",
        };
        if let Overlay::ToolOutput(menu) = &mut self.state.overlay {
            menu.invalidate_copy();
            menu.copy_note = Some(note);
        }
        true
    }

    pub(super) fn copy_guard(&self) -> Result<Guard, &'static str> {
        self.copy_guard_for(CopySurface::Composer)
    }

    pub(super) fn tab_action_guard(&self) -> Option<Guard> {
        self.copy_guard_for(CopySurface::TabPicker).ok()
    }

    fn copy_guard_for(&self, surface: CopySurface) -> Result<Guard, &'static str> {
        let state = &self.state;
        let foreground = match surface {
            CopySurface::Timeline => state.timeline_menu().is_some(),
            CopySurface::Composer => state.overlay.is_none(),
            CopySurface::TabPicker => {
                !state.selection.active()
                    && !state.clipboard_barrier
                    && !state.history_barrier
                    && state.active_agent == self.active_agent
                    && state.mode == self.runner.mode()
                    && state.model_id == self.runner.config().model.id
                    && matches!(state.overlay, Overlay::Tabs { closed: false, .. })
                    && self.owns_tool_output()
            }
            CopySurface::ToolPage => {
                !state.selection.active()
                    && !state.clipboard_barrier
                    && !state.history_barrier
                    && state.active_agent == self.active_agent
                    && state.mode == self.runner.mode()
                    && state.model_id == self.runner.config().model.id
                    && state.displayed_tool_output().is_some()
                    && self.owns_tool_output()
                    && self.directory_policy_current()
            }
        };
        const STALE: &str = "Copy requires an idle, visible chat. Your draft was kept.";
        if self.quitting
            || self.active_job.is_some()
            || self.turn_runner.is_some()
            || self.subtask.is_some()
            || self.active_clipboard.is_some()
            || self.terminal_action.is_some()
            || !state.tab_idle()
            || !foreground
            || !state.tabs.running.is_empty()
            || state.session_id != Some(self.session_id)
            || state.workspace_root != self.runtime.workspace_root
            || !self.workspace_identity_matches()
            || !self.live_tabs.is_empty()
        {
            return Err(STALE);
        }
        let owner = self
            .runtime
            .repository
            .get_session(self.session_id)
            .ok()
            .flatten()
            .ok_or(STALE)?;
        if owner.workspace_path != self.runtime.workspace_key
            || owner.parent_id != self.state.worker_parent
            || !self.visible_copy_owner(&owner)
        {
            return Err(STALE);
        }
        Guard::new(&self.runtime, &self.secret_store)
    }

    /// A click selects one persisted prompt. It never authorizes an action
    /// or resolves a different row by matching the prompt's text.
    fn review_clicked_prompt(
        &mut self,
        source: Source,
        created: i64,
        mention: Option<Uuid>,
    ) -> Option<Box<Link>> {
        let (Some(id), Some(owner)) = (source.message, self.prompt_owner(self.session_id)) else {
            return None;
        };
        if !self.state.selectable_chat() || self.active_clipboard.is_some() {
            return None;
        }
        self.state.open_navigation(true, "");
        self.bind_timeline();
        let saved = self.state.select_timeline_prompt(&source)
            && self.timeline_authorized(&source)
            && self
                .runtime
                .repository
                .matches_saved_prompt(&owner, id, created, &source.text)
                .unwrap_or(false)
            && self.timeline_revision_current();
        if !saved {
            self.state.close_overlay();
            return None;
        }
        if let Some(destination) = mention
            .filter(|_| source.reusable_prompt())
            .and_then(|target| Destination::capture(&self.state, target))
        {
            let revision = self.state.timeline_menu()?.revision?;
            self.state.close_overlay();
            self.state.suppress_repeat = true;
            return Some(Box::new(Link {
                choices: Box::default(),
                visible_reply: None,
                destination,
                index: source.index,
                message: id,
                created,
                reply: false,
                revision,
                epoch: self.state.transcript_epoch,
                screen: None,
            }));
        }
        if let Some(menu) = self.state.timeline_menu_mut() {
            menu.review = Some(Review::new(source));
            self.state.suppress_repeat = true;
        }
        None
    }

    /// A new row selection needs its own paint. A fresh press on the
    /// original destination also requires both transcript and owner checks.
    pub(super) fn linked_tab_key(&mut self, key: KeyEvent) -> bool {
        if self.reply_picker_key(key) {
            return true;
        }
        let Some(link) = self.state.tab_link.as_ref() else {
            return false;
        };
        let Overlay::Tabs {
            closed: false,
            selected,
            matches,
            painted,
            ..
        } = &self.state.overlay
        else {
            self.state.tab_link = None;
            return false;
        };
        if !self.state.prompt_available()
            || key.code == KeyCode::Esc
            || matches!(key.code, KeyCode::Char('c' | 'C'))
                && key
                    .modifiers
                    .contains(crossterm::event::KeyModifiers::CONTROL)
        {
            return false;
        }
        if link.screen.is_none() {
            return true;
        }
        let commit = matches!(key.code, KeyCode::Enter | KeyCode::Delete);
        if commit && !key.modifiers.is_empty() {
            return true;
        }
        if !commit && (key.code != KeyCode::Tab || !key.modifiers.is_empty()) {
            return false;
        }
        if key.kind != KeyEventKind::Press
            || painted.is_none()
            || *painted != matches.get(*selected).copied()
        {
            return true;
        }
        if *painted != Some(link.destination.target.id) || self.link_current(link) {
            // Release the one-shot guard only to this validated physical
            // Select/Close. Tab insertion has its own checked receipt.
            if commit {
                self.state.tab_link = None;
            }
            return false;
        }
        self.state.close_overlay();
        self.state.clipboard_barrier = true;
        self.state.suppress_repeat = true;
        self.state.push_notice(
            NoticeKind::Warning,
            "Mention changed or unavailable. Your draft was kept.",
        );
        true
    }

    fn reply_access(&self) -> bool {
        let access = crate::tui::saved_search::scan::Access {
            base: self.runtime.permission_requester.clone(),
            agent: self.runner.config().permission_requester.clone(),
        };
        access.permits(self.session_id)
    }

    fn verified_reply_row<R>(&self, link: &Link<R>) -> bool {
        let state = &self.state;
        // An ID split across two assistant rows cannot vouch for either
        // projection, even if both rows show the same text.
        let mut rows =
            state
                .transcript
                .iter()
                .enumerate()
                .filter_map(|(index, entry)| match entry {
                    TranscriptEntry::Assistant { message_id, .. }
                        if *message_id == link.message =>
                    {
                        Some(index)
                    }
                    _ => None,
                });
        state.completed_reply == Some((link.message, link.created))
            && state.stream_assistant.is_none()
            && state.last_exit_code == 0
            && state.turn_finished_seen
            && state.last_stop == Some(opencode_core::TurnStopReason::Completed)
            && rows.next() == Some(link.index)
            && rows.next().is_none()
            && self.reply_access()
    }

    fn link_source_current<R>(&self, link: &Link<R>) -> bool {
        let state = &self.state;
        if link.epoch != state.transcript_epoch
            || !state.tabs.running.is_empty()
            || !self.live_tabs.is_empty()
            || state.queued().is_some()
            || state.prompt_folded(link.index)
            || state.partial_prompts.contains(&link.index)
            || state.media_history.contains(link.index)
            || !self.directory_owner()
            || !self.destination_current(link.destination)
        {
            return false;
        }
        let Some((role, text)) = VisibleText::new(state).part(link.index) else {
            return false;
        };
        if link.reply {
            if role != "assistant"
                || !self.verified_reply_row(link)
                || crate::tui::tabs::reply_targets(text, state.view.markdown_source).is_none_or(
                    |targets| !targets.iter().any(|t| t.id == link.destination.target.id),
                )
            {
                return false;
            }
        } else if role != "user"
            || state.prompt_rows.get(&link.index) != Some(&link.message)
            || state.prompt_times.get(&link.message) != Some(&(link.index, link.created))
        {
            return false;
        }
        let Some(owner) = self.prompt_owner(self.session_id) else {
            return false;
        };
        if !Guard::new(&self.runtime, &self.secret_store)
            .is_ok_and(|guard| safe_mention(&guard, text, link.reply))
        {
            return false;
        }
        let repo = &self.runtime.repository;
        let verified = if link.reply {
            repo.matches_saved_reply(&owner, link.message, link.created, text)
        } else {
            repo.matches_saved_prompt(&owner, link.message, link.created, text)
        };
        verified.unwrap_or(false)
    }

    fn link_current(&self, link: &Link) -> bool {
        self.link_source_current(link)
            && self
                .runtime
                .repository
                .chat_window_review_matches(self.session_id, link.revision)
                .unwrap_or(false)
    }

    async fn inspect_link(&mut self, link: Box<Link>) {
        let id = link.destination.target.id;
        let verified = if link.reply {
            self.link_current(&link)
        } else {
            self.destination_current(link.destination)
        };
        if verified {
            Box::pin(self.tab_action(self.session_id, TabAction::Inspect(id))).await;
            if matches!(&self.state.overlay, Overlay::Tabs{matches,selected,closed:false,..}
                if matches.get(*selected)==Some(&id))
            {
                if !link.choices.is_empty() {
                    if let Overlay::Tabs {
                        matches,
                        selected,
                        painted,
                        ..
                    } = &mut self.state.overlay
                    {
                        *matches = link.choices.iter().map(|item| item.target.id).collect();
                        *selected = 0;
                        *painted = None;
                    }
                }
                self.state.tab_link = Some(link);
                self.state.suppress_repeat = true;
                return;
            }
        }
        self.state.close_overlay();
        self.state.clipboard_barrier = true;
        self.state.push_notice(
            NoticeKind::Warning,
            "Mention unavailable. Your draft was kept.",
        );
    }

    // Resolve the literal once per hover. Never load the target transcript
    // or acquire a clipboard capability. A changed database, viewport or
    // session retires the preview, even while the mouse is stationary.
    fn reply_hover(
        &self,
        index: usize,
        message: Uuid,
        created: i64,
        target: Uuid,
    ) -> Option<Box<ReplyHover>> {
        let destination = Destination::capture(&self.state, target)?;
        let repo = &self.runtime.repository;
        let revision = repo.saved_search_revision().ok()?;
        if !self.reply_title_allowed(target) {
            return None;
        }
        let link = ReplyHover {
            choices: Box::default(),
            visible_reply: None,
            destination,
            index,
            message,
            created,
            reply: true,
            revision,
            epoch: self.state.transcript_epoch,
            screen: None,
        };
        (self.link_source_current(&link) && repo.saved_search_revision().ok()? == revision)
            .then(|| Box::new(link))
    }

    pub(super) fn recheck_hovered_reply(&mut self) {
        let Some(hover) = self.state.selection.hover.as_deref() else {
            return;
        };
        if self.active_clipboard.is_some()
            || self.state.directory_blurred
            || !self.state.selectable_chat()
            || self.active_agent != self.state.active_agent
            || self.state.session_id != Some(self.session_id)
            || !self.workspace_identity_matches()
            || self.runtime.repository.saved_search_revision().ok() != Some(hover.revision)
            || Destination::capture(&self.state, hover.destination.target.id)
                != Some(hover.destination)
        {
            self.state.selection.hover = None;
        }
    }

    pub(super) async fn selection_event(
        &mut self,
        event: &Event,
        send: impl AsyncFnOnce(&str) -> std::io::Result<&'static str>,
    ) -> bool {
        if let Event::Key(key) = event {
            if self.state.selection.active() && ask_key(*key) {
                if key.kind == KeyEventKind::Press {
                    self.ask_selected_passage();
                }
                return true;
            }
            if self.reply_shortcut(*key) {
                if key.kind == KeyEventKind::Press {
                    self.review_reply_links().await;
                }
                return true;
            }
        }
        let prior = self.state.selection.hover.take();
        match self.state.selection_action(event) {
            Action::Skip => return false,
            Action::Changed => {
                use crossterm::event::{MouseButton, MouseEventKind};
                if matches!(event, Event::Mouse(mouse)
                    if mouse.kind == MouseEventKind::Down(MouseButton::Left))
                    && !self.state.view.copy_on_select
                {
                    if let Some(field) = EditorField::identity(self, false) {
                        self.state.selection.bind_field(field);
                    }
                }
                return true;
            }
            Action::Prompt(source, created, mention) => {
                self.state.selection.clear();
                if let Some(link) = self.review_clicked_prompt(source, created, mention) {
                    self.inspect_link(link).await;
                }
                return true;
            }
            Action::ReplyLink {
                index,
                message,
                created,
                target,
            } => {
                if matches!(event,Event::Mouse(mouse) if mouse.kind==crossterm::event::MouseEventKind::Moved)
                {
                    if let Some(hover) = prior.filter(|hover| {
                        let link = hover;
                        link.index == index
                            && link.message == message
                            && link.created == created
                            && link.destination.target.id == target
                            && link.epoch == self.state.transcript_epoch
                    }) {
                        self.state.selection.hover = Some(hover);
                        self.recheck_hovered_reply();
                        return self.state.selection.hover.is_none();
                    }
                    self.state.selection.hover = self.reply_hover(index, message, created, target);
                    return self.state.selection.hover.is_some();
                }
                self.state.selection.clear();
                let Some(("assistant", text)) = VisibleText::new(&self.state).part(index) else {
                    return true;
                };
                if !self.state.selectable_chat()
                    || !self.reply_access()
                    || !Guard::new(&self.runtime, &self.secret_store)
                        .is_ok_and(|guard| safe_mention(&guard, text, true))
                {
                    return true;
                }
                if let Some(destination) = Destination::capture(&self.state, target)
                    .filter(|&destination| self.destination_current(destination))
                {
                    if let Some(revision) = self.timeline_revision() {
                        self.inspect_link(Box::new(Link {
                            choices: Box::default(),
                            visible_reply: None,
                            destination,
                            index,
                            message,
                            created,
                            reply: true,
                            revision,
                            epoch: self.state.transcript_epoch,
                            screen: None,
                        }))
                        .await;
                    }
                }
                return true;
            }
            Action::Image(source, image) => {
                self.state.selection.clear();
                self.open_clicked_image(source, image);
                return true;
            }
            Action::Copy => {}
        }
        let text = self
            .copy_guard()
            .and_then(|guard| self.state.selection.checked(&self.state, &guard));
        self.state.selection.clear();
        let (kind, notice) = match text {
            Err(reason) => (NoticeKind::Warning, reason),
            Ok(text) => match send(&text).await {
                Ok(note) => (NoticeKind::Info, note),
                Err(_) => (NoticeKind::Error, "Clipboard unavailable."),
            },
        };
        self.state.push_notice(kind, notice);
        true
    }

    pub(super) fn paint_copy_frame(&mut self, screen: ratatui::layout::Size) {
        self.copy_frame = None;
        let state = &self.state;
        if state.keymap.copy_targets().next().is_none()
            || screen.width < 24
            || screen.height < 8
            || !state.chat_frame_ready()
            || !state.copy_shortcut_ready()
        {
            return;
        }
        self.copy_frame = EditorField::capture(self, false).map(|field| {
            Box::new(CopyFrame {
                field,
                entries: state.transcript.len(),
                screen,
            })
        });
    }

    pub(super) fn check_copy_screen(&mut self, screen: ratatui::layout::Size) {
        if self
            .copy_frame
            .as_ref()
            .is_some_and(|frame| frame.screen != screen)
        {
            self.copy_frame = None;
        }
        if self
            .copy_prefix
            .as_ref()
            .is_some_and(|prefix| prefix.frame.screen != screen)
        {
            self.copy_prefix = None;
            self.state.interrupt_leader();
        }
    }

    /// Only a physical prefix at an idle, visible composer can begin a
    /// shortcut. Recheck the checkout, loaded projection, policy and
    /// database when the suffix arrives and again at chat confirmation.
    pub(super) fn capture_copy_prefix(&mut self) -> Option<Box<CopyPrefix>> {
        let frame = self.copy_frame.take()?;
        let state = &self.state;
        if !state.copy_shortcut_ready()
            || self.options.mini_replay != state.mini_replay
            || !frame.field.current(self, false)
            || frame.entries != state.transcript.len()
        {
            return None;
        }
        let revision = self.runtime.repository.saved_search_revision().ok()?;
        Some(Box::new(CopyPrefix {
            frame,
            at: state.leader_at?,
            keymap: state.keymap.clone(),
            revision,
            layout: (state.mini_replay, state.mini_quiet),
            view: state.view,
            targets: state
                .keymap
                .copy_targets()
                .map(|target| (target, Stamp::capture(state, target)))
                .collect(),
            ticket: Uuid::new_v4(),
        }))
    }

    pub(super) async fn copy_shortcut_from_key(
        &mut self,
        key: KeyEvent,
        target: CopyTarget,
        prefix: Option<Box<CopyPrefix>>,
        send: impl AsyncFnOnce(&str) -> std::io::Result<&'static str>,
    ) {
        let Some(owner) = prefix.filter(|p| {
            key.kind == KeyEventKind::Press
                && p.at.elapsed() < p.view.leader_window()
                && self.state.leader_at.is_none()
                && p.keymap.copy_suffix(key) == Some(target)
        }) else {
            self.state.push_notice(NoticeKind::Warning, CHANGED);
            return;
        };
        match owner.validate(self, target) {
            Err(reason) => self.state.push_notice(NoticeKind::Warning, reason),
            Ok((_, stamp)) if target == CopyTarget::Chat => {
                self.state.overlay = Overlay::ChatCopy(Box::new(ChatCopy {
                    session: self.session_id,
                    ticket: owner.ticket,
                    messages: stamp.messages,
                    bytes: stamp.bytes,
                    screen: None,
                    interrupted: false,
                }));
                self.copy_review = Some(owner);
            }
            Ok((text, _)) => self.send_copy(&text, false, send).await,
        }
    }

    pub(super) async fn chat_copy_from_key(
        &mut self,
        key: KeyEvent,
        send: impl AsyncFnOnce(&str) -> std::io::Result<&'static str>,
    ) {
        let Overlay::ChatCopy(menu) = &self.state.overlay else {
            return;
        };
        if key.kind == KeyEventKind::Release {
            return;
        }
        self.state.suppress_repeat = true;
        let confirm = DirectoryCopy::confirms(key);
        let cancel = key.code == KeyCode::Esc && key.modifiers.is_empty()
            || key.modifiers == crossterm::event::KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C'));
        if !confirm && !cancel {
            return;
        }
        let owner = self.copy_review.take().filter(|proof| {
            menu.screen.is_some()
                && !menu.interrupted
                && menu.ticket == proof.ticket
                && menu.session == self.session_id
        });
        let counts = (menu.messages, menu.bytes);
        self.state.close_overlay();
        if confirm {
            let result = owner
                .as_ref()
                .ok_or(CHANGED)
                .and_then(|proof| proof.validate(self, CopyTarget::Chat));
            match result {
                Ok((text, stamp)) if (stamp.messages, stamp.bytes) == counts => {
                    self.send_copy(&text, false, send).await
                }
                Ok(_) => self.state.push_notice(NoticeKind::Warning, CHANGED),
                Err(reason) => self.state.push_notice(NoticeKind::Warning, reason),
            }
        }
        self.state.clipboard_barrier = true;
    }

    pub(super) async fn copy_from_key(
        &mut self,
        key: KeyEvent,
        target: CopyTarget,
        send: impl AsyncFnOnce(&str) -> std::io::Result<&'static str>,
    ) {
        let intent = self.clipboard_intent(key, target);
        if target == CopyTarget::Directory {
            let result = match intent {
                Ok(intent) => self.review_directory_copy(intent).await,
                Err(reason) => Err(reason),
            };
            if let Err(reason) = result {
                self.state.push_notice(NoticeKind::Warning, reason);
            }
            return;
        }
        let text = intent.and_then(|_| {
            // Unlike /copy id, --session cannot reopen a delegated worker.
            // Recheck the live parent, workspace and layout before sending.
            if target == CopyTarget::Resume
                && (!self.directory_owner()
                    || self.options.mini_replay.is_some() != self.state.mini_replay.is_some())
            {
                return Err(
                    "Open an unarchived parent chat in this workspace to copy a resume command.",
                );
            }
            checked(&self.state, target, &self.copy_guard()?)
        });
        match text {
            Err(reason) => self.state.push_notice(NoticeKind::Warning, reason),
            Ok(text) => self.send_copy(&text, true, send).await,
        }
    }

    /// Only the final native spelling can reach the clipboard. The location
    /// can change outside this terminal, so obtain fresh guarded metadata
    /// both when opening the review and after the confirming key.
    async fn clipboard_directory(
        &self,
    ) -> Result<(Zeroizing<String>, DirectoryId, super::directory::Listing), &'static str> {
        if !self.state.overlay.is_none()
            || self.active_clipboard.is_some()
            || self.state.has_files()
            || self.state.directory_blurred
            || self.state.selection.active()
            || self.state.clipboard_barrier
            || !self.live_tabs.is_empty()
            || !self.state.tabs.running.is_empty()
            || !self.directory_owner()
        {
            return Err(UNAVAILABLE);
        }
        let (listing, _) = self.guarded_directory().await.ok_or(UNAVAILABLE)?;
        let (path, id) = listing.copy_path().ok_or(UNAVAILABLE)?;
        let guard = self.copy_guard()?;
        if !guard.safe(path)
            || !guard.safe(&opencode_core::normalize_path(std::path::Path::new(path)))
            || !self.directory_policy_current()
            || !self.directory_owner()
            || !self.still_here(&listing)
        {
            return Err(UNAVAILABLE);
        }
        Ok((Zeroizing::new(path.to_owned()), id, listing))
    }

    async fn review_directory_copy(&mut self, intent: Box<Intent>) -> Result<(), &'static str> {
        let (path, identity, _) = self.clipboard_directory().await?;
        if Intent::current(&self.state).as_ref() != Some(&intent)
            || !self.state.composer.copy_origin()
        {
            return Err(DIRECT);
        }
        self.state.composer.copy_intent = Some(intent.clone());
        let review = DirectoryCopy::new(
            &self.state,
            DirectorySource::Command(intent),
            path,
            identity,
        );
        self.state.overlay = Overlay::DirectoryCopy(Box::new(review));
        self.state.suppress_repeat = true;
        Ok(())
    }

    pub(super) async fn review_clicked_directory(&mut self, target: Box<DirectoryPointer>) {
        let source = DirectorySource::Label(target);
        if !self.state.offers_directory() || !source.current(&self.state) {
            return;
        }
        let (path, identity, _) = match self.clipboard_directory().await {
            Ok(current) => current,
            Err(reason) => {
                self.state.push_notice(NoticeKind::Warning, reason);
                return;
            }
        };
        if !self.state.offers_directory() || !source.current(&self.state) {
            return;
        }
        let review = DirectoryCopy::new(&self.state, source, path, identity);
        self.state.overlay = Overlay::DirectoryCopy(Box::new(review));
        self.state.suppress_repeat = true;
    }

    pub(super) async fn confirm_directory_copy(
        &mut self,
        key: KeyEvent,
        ticket: Uuid,
        send: impl AsyncFnOnce(&str) -> std::io::Result<&'static str>,
    ) {
        if !matches!(&self.state.overlay,Overlay::DirectoryCopy(menu) if menu.ticket==Some(ticket))
        {
            return;
        }
        let Overlay::DirectoryCopy(mut menu) =
            std::mem::replace(&mut self.state.overlay, Overlay::None)
        else {
            return;
        };
        self.state.reset_interrupt();
        self.state.suppress_repeat = true;
        let Some(choice) = menu.selected(key) else {
            return;
        };
        if !menu.current(&self.state) {
            return;
        }
        let current = self.clipboard_directory().await;
        if !menu.current(&self.state) {
            return;
        }
        if !current.is_ok_and(|(path, identity, _)| identity == menu.identity && path == menu.path)
        {
            self.state.composer.copy_intent = None;
            self.state.push_notice(NoticeKind::Warning, UNAVAILABLE);
            return;
        }
        if choice == DirectoryChoice::Reveal {
            menu.disarm();
            menu.reviewing_reveal = true;
            self.state.overlay = Overlay::DirectoryCopy(menu);
            return;
        }
        self.state.composer.copy_intent = None;
        if choice == DirectoryChoice::Copy {
            self.send_copy(&menu.path, menu.consumes_command(), send)
                .await;
        } else {
            // The project picker is read-only until a separately reviewed
            // selection. Ctrl+M there reviews a move to a different workspace.
            self.workspace_action(
                self.session_id,
                WorkspaceAction::Browse {
                    list: WorkspaceList::Projects,
                    query: String::new(),
                    selected: None,
                },
            )
            .await;
            if menu.consumes_command()
                && matches!(&self.state.overlay, Overlay::Workspaces(menu)
                if menu.session == self.session_id && menu.list == WorkspaceList::Projects)
            {
                self.state.composer.clear();
            }
        }
    }

    /// Ctrl+O in the second, fully painted review is not an Effect. A
    /// synthetic command or key handler never gets a launcher callback.
    pub(super) async fn prepare_directory_reveal(
        &mut self,
        key: KeyEvent,
    ) -> Option<ReviewedFolder> {
        if !self
            .state
            .displayed_directory_copy()
            .is_some_and(|menu| menu.reveal_key(key))
        {
            return None;
        }
        let Overlay::DirectoryCopy(review) =
            std::mem::replace(&mut self.state.overlay, Overlay::None)
        else {
            return None;
        };
        self.state.reset_interrupt();
        self.state.suppress_repeat = true;
        if let Ok((path, identity, listing)) = self.clipboard_directory().await {
            if review.current(&self.state) && path == review.path && identity == review.identity {
                return Some(ReviewedFolder { review, listing });
            }
        }
        self.state.composer.copy_intent = None;
        self.state.push_notice(NoticeKind::Warning, NOT_REVEALED);
        None
    }

    pub(super) fn finish_directory_reveal(
        &mut self,
        folder: ReviewedFolder,
        size: ratatui::layout::Size,
        interrupted: bool,
        launch: impl FnOnce(&str, &std::path::Path, DirectoryId) -> std::io::Result<()>,
    ) {
        let ReviewedFolder { review, listing } = folder;
        if !review.current(&self.state) || !self.state.overlay.is_none() {
            return;
        }
        self.state.composer.copy_intent = None;
        if interrupted
            || review.screen != Some(size)
            || !self.copy_guard().is_ok_and(|guard| {
                guard.safe(&review.path)
                    && guard.safe(&opencode_core::normalize_path(std::path::Path::new(
                        &*review.path,
                    )))
            })
            || !self.directory_policy_current()
            || !self.directory_owner()
            || !self.still_here(&listing)
        {
            self.state.clipboard_barrier = true;
            self.state.push_notice(NoticeKind::Warning, NOT_REVEALED);
            return;
        }
        if launch(&review.path, &self.runtime.workspace_root, review.identity).is_ok() {
            if review.consumes_command() {
                self.state.composer.clear();
            }
            self.state
                .push_notice(NoticeKind::Info, "Sent reveal request to file manager.");
        } else {
            self.state
                .push_notice(NoticeKind::Error, "File manager unavailable.");
        }
    }

    async fn send_copy(
        &mut self,
        text: &str,
        clear_command: bool,
        send: impl AsyncFnOnce(&str) -> std::io::Result<&'static str>,
    ) {
        match send(text).await {
            Ok(note) => {
                if clear_command {
                    self.state.composer.clear();
                }
                self.state.push_notice(NoticeKind::Info, note);
            }
            Err(_) => self
                .state
                .push_notice(NoticeKind::Error, "Clipboard unavailable."),
        }
    }
}
