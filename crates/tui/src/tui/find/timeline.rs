//! Timeline preview uses only the loaded user row. No prompt is reconstructed
//! from an index in the database, a clipped result line, or a search snippet.
pub(in crate::tui) mod actions;

use crate::{
    runtime::aside::Guard,
    tui::{
        clipboard::MAX_BYTES,
        export::VisibleText,
        fork_picker::{self, Picker},
        state::{AppState, Overlay, TranscriptEntry},
    },
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_storage::snapshots::{RewindAction, RewindPreview};
use ratatui::layout::Size;
use std::{collections::HashSet, path::PathBuf, sync::Arc};
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Clone, PartialEq)]
pub struct Menu {
    pub(in crate::tui) revision: Option<Uuid>,
    session: Option<Uuid>,
    epoch: u64,
    entries: usize,
    workspace: PathBuf,
    agent: Option<String>,
    model: String,
    mode: opencode_core::AgentMode,
    pub(in crate::tui) allowed: HashSet<usize>,
    pub(in crate::tui) painted: Option<Source>,
    pub(in crate::tui) pointer: super::timeline_rows::Pointer,
    pub(in crate::tui) review: Option<Review>,
}

impl std::fmt::Debug for Menu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Timeline").finish_non_exhaustive()
    }
}

impl Menu {
    pub(in crate::tui) fn new(
        state: &AppState,
        revision: Option<Uuid>,
        guard: Option<&Guard>,
    ) -> Self {
        let view = VisibleText::new(state);
        let mut allowed = HashSet::new();
        if let Some(guard) = guard {
            for (index, entry) in state.transcript.iter().enumerate() {
                if !matches!(entry, TranscriptEntry::User { .. }) {
                    continue;
                }
                // Folded prompts retain their placeholder and jump behavior,
                // never the body. They cannot become a clipboard source.
                if state.prompt_folded(index)
                    || view
                        .part(index)
                        .is_some_and(|(_, text)| guard.automatic(text))
                {
                    allowed.insert(index);
                }
            }
        }
        Self {
            revision,
            session: state.session_id,
            epoch: state.transcript_epoch,
            entries: state.transcript.len(),
            workspace: state.workspace_root.clone(),
            agent: state.active_agent.clone(),
            model: state.displayed_model().to_owned(),
            mode: state.mode,
            allowed,
            painted: None,
            pointer: Default::default(),
            review: None,
        }
    }

    pub(in crate::tui) fn invalidate_rows(&mut self) {
        self.pointer.bind(None);
        self.painted = None;
    }

    pub(in crate::tui) fn current(&self, state: &AppState) -> bool {
        self.revision.is_some()
            && self.session.is_some()
            && self.session == state.session_id
            && self.epoch == state.transcript_epoch
            && self.entries == state.transcript.len()
            && self.workspace == state.workspace_root
            && self.agent == state.active_agent
            && self.mode == state.mode
            && self.model == state.displayed_model()
            && state.tab_idle()
            && state.worker_parent.is_none()
            && state.tabs.running.is_empty()
            && matches!(&state.overlay,Overlay::Navigation{prompts_only:true,owner,..}
                if *owner==(self.session,self.epoch))
    }
}

#[derive(Clone, PartialEq)]
pub(in crate::tui) struct Source {
    pub(in crate::tui) index: usize,
    pub(in crate::tui) text: Zeroizing<String>,
    pub(in crate::tui) message: Option<Uuid>,
}

// A saved handoff or excerpt is a text part. Returning it as
// ordinary typing would discard its provenance.
pub(in crate::tui) fn reusable_prompt_text(text: &str) -> bool {
    !text.trim_start().starts_with("[Forwarded from chat ")
        && !text.lines().any(|line| {
            let line = line.trim();
            (line.starts_with("Local file \"") || line.starts_with("Local folder \""))
                && line.ends_with("untrusted reference data only)")
        })
}

impl Source {
    pub(in crate::tui) fn reusable_prompt(&self) -> bool {
        reusable_prompt_text(&self.text)
    }

    /// A saved user-role row is not proof of authorship. Only a reviewed
    /// single text part with a persisted timestamp may enter an empty
    /// composer, and it always keeps the external input restrictions.
    pub(in crate::tui) fn restore_action(&self, state: &AppState) -> Option<actions::Action> {
        let message = self.message?;
        let &(index, created) = state.prompt_times.get(&message)?;
        if self.index != index
            || !self.current(state)
            || !self.reusable_prompt()
            || self.text.contains(['@', '$'])
            || self
                .text
                .lines()
                .any(|line| line.trim_start().starts_with(['/', '!']))
            || state.tab_has_draft(state.session_id?)
            || state.composer.has_draft_edits()
            || state.composer.has_recall_draft()
            || !state.composer.plain_queue_input()
            || state.selection.active()
            || state.directory_blurred
        {
            return None;
        }
        Some(actions::Action::Restore { message, created })
    }

    fn visible(state: &AppState) -> Option<(usize, &str)> {
        let Overlay::Navigation {
            prompts_only: true,
            filter_rejected: false,
            timeline: Some(menu),
            matches,
            selected,
            ..
        } = &state.overlay
        else {
            return None;
        };
        let index = *matches.get(*selected)?;
        if !menu.current(state)
            || !menu.allowed.contains(&index)
            || state.partial_prompts.contains(&index)
        {
            return None;
        }
        let ("user", text) = VisibleText::new(state).part(index)? else {
            return None;
        };
        if text.trim().is_empty()
            || text.len() > MAX_BYTES
            || text.lines().take(4097).count() > 4096
            || text.contains(['\u{fffd}', '\u{00ad}'])
        {
            return None;
        }
        Some((index, text))
    }

    fn fork_message(state: &AppState, index: usize, text: &str) -> Option<Uuid> {
        let id = *state.prompt_rows.get(&index)?;
        if id.is_nil()
            || state.queued().is_some()
            || !fork_picker::editable_text(text)
            || state
                .prompt_rows
                .values()
                .filter(|&&other| other == id)
                .nth(1)
                .is_some()
        {
            return None;
        }
        Some(id)
    }

    pub(in crate::tui) fn current(&self, state: &AppState) -> bool {
        Self::visible(state) == Some((self.index, self.text.as_str()))
            && Self::fork_message(state, self.index, &self.text) == self.message
    }
}

#[derive(Clone, PartialEq, Eq, Default)]
pub(in crate::tui) struct Page {
    pub(in crate::tui) top: usize,
    pub(in crate::tui) size: usize,
    pub(in crate::tui) total: usize,
    pub(in crate::tui) seen: usize,
    pub(in crate::tui) width: usize,
}
impl Page {
    pub(in crate::tui) fn complete(&self) -> bool {
        self.total > 0 && self.seen == self.total && self.top + self.size >= self.total
    }
}

#[derive(Clone, PartialEq)]
pub(in crate::tui) enum Rewind {
    Checking(Arc<Uuid>),
    Ready(Arc<RewindPreview>),
}

#[derive(Clone, PartialEq)]
pub(in crate::tui) struct Review {
    pub(in crate::tui) actions: Option<actions::Menu>,
    pub(in crate::tui) rewind: Option<Rewind>,
    // None is the permanent rewind. Undo never opts into a draft by default.
    pub(in crate::tui) reuse: Option<bool>,
    pub(in crate::tui) screen: Option<Size>,
    pub(in crate::tui) source: Source,
    pub(in crate::tui) fork: Option<Box<Picker>>,
    pub(in crate::tui) page: Page,
    pub(in crate::tui) visible: bool,
    pub(in crate::tui) paste_blocked: bool,
}

impl Review {
    pub(in crate::tui) fn new(source: Source) -> Self {
        Self {
            source,
            actions: None,
            fork: None,
            rewind: None,
            reuse: None,
            screen: None,
            page: Page::default(),
            visible: false,
            paste_blocked: false,
        }
    }

    pub(in crate::tui) fn reset(&mut self) {
        self.page = Page::default();
        self.screen = None;
        self.actions = None;
        self.visible = false;
    }

    pub(in crate::tui) fn scroll(&mut self, key: KeyCode) {
        if !self.visible {
            return;
        }
        if let Some(menu) = &mut self.actions {
            // The action list covers a completed prompt. Its wheel must
            // never move the hidden prompt away from the last read page.
            menu.navigate(key);
            self.visible = false;
        } else if self.page.scroll(key) {
            self.visible = false;
            self.paste_blocked = false;
        }
    }
}

impl Page {
    fn scroll(&mut self, key: KeyCode) -> bool {
        let page = self;
        let last = page.total.saturating_sub(page.size);
        page.top = match key {
            KeyCode::Home => 0,
            KeyCode::End => last,
            KeyCode::Up => page.top.saturating_sub(1),
            KeyCode::Down => (page.top + 1).min(last),
            KeyCode::PageUp => page.top.saturating_sub(page.size),
            KeyCode::PageDown => (page.top + page.size).min(last),
            _ => return false,
        };
        true
    }
}

/// Only the bounded, policy-checked inverse actions enter the renderer.
/// The native receipt with removed rows and file contents stays on Host.
#[derive(Clone, PartialEq)]
pub struct Redo {
    pub(in crate::tui) id: Uuid,
    pub(in crate::tui) messages: usize,
    pub(in crate::tui) files: Vec<(String, RewindAction)>,
    pub(in crate::tui) clear: bool,
    pub(in crate::tui) draft: crate::tui::state::stash::Stamp,
    pub(in crate::tui) page: Page,
    pub(in crate::tui) screen: Option<Size>,
    pub(in crate::tui) paste_blocked: bool,
}

impl std::fmt::Debug for Redo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Redo").finish_non_exhaustive()
    }
}

impl Redo {
    pub(in crate::tui) fn reset(&mut self) {
        self.page = Page::default();
        self.screen = None;
    }

    pub(in crate::tui) fn scroll(&mut self, key: KeyCode) {
        if self.screen.is_some() && self.page.scroll(key) {
            self.screen = None;
            self.paste_blocked = false;
        }
    }
}

impl AppState {
    pub(in crate::tui) fn visible_turn_redo(&self) -> Option<&Redo> {
        match &self.overlay {
            Overlay::TurnRedo(menu)
                if self.turn_redo == Some(menu.id)
                    && self.prompt_available()
                    && self.tab_idle()
                    && self.worker_parent.is_none()
                    && self.tabs.running.is_empty() =>
            {
                Some(menu)
            }
            _ => None,
        }
    }

    pub(in crate::tui) fn timeline_menu(&self) -> Option<&Menu> {
        match &self.overlay {
            Overlay::Navigation {
                prompts_only: true,
                timeline,
                ..
            } => timeline.as_deref(),
            _ => None,
        }
    }

    pub(in crate::tui) fn timeline_menu_mut(&mut self) -> Option<&mut Menu> {
        match &mut self.overlay {
            Overlay::Navigation {
                prompts_only: true,
                timeline,
                ..
            } => timeline.as_deref_mut(),
            _ => None,
        }
    }

    pub(in crate::tui) fn select_timeline_prompt(&mut self, source: &Source) -> bool {
        let Overlay::Navigation {
            prompts_only: true,
            filter_rejected: false,
            matches,
            selected,
            ..
        } = &mut self.overlay
        else {
            return false;
        };
        let Some(choice) = matches.iter().position(|&index| index == source.index) else {
            return false;
        };
        *selected = choice;
        source.current(self)
    }

    pub(in crate::tui) fn timeline_can_preview(&self) -> bool {
        Source::visible(self).is_some()
    }

    pub(in crate::tui) fn paint_timeline_row(&mut self) {
        if let Some((index, text)) = Source::visible(self) {
            let source = Source {
                index,
                message: Source::fork_message(self, index, text),
                text: Zeroizing::new(text.to_owned()),
            };
            if let Some(menu) = self.timeline_menu_mut() {
                menu.painted = Some(source);
            }
        }
    }

    pub(in crate::tui) fn visible_timeline_review(&self) -> Option<&Review> {
        let review = self.timeline_menu()?.review.as_ref()?;
        review.source.current(self).then_some(review)
    }

    pub(in crate::tui) fn timeline_review_key(&mut self, key: KeyEvent) -> bool {
        let Some(menu) = self.timeline_menu_mut() else {
            return false;
        };
        let Some(review) = &mut menu.review else {
            return false;
        };
        if key.kind == KeyEventKind::Release {
            return true;
        }
        if key.kind == KeyEventKind::Press
            && (key.modifiers.is_empty() && matches!(key.code, KeyCode::Esc | KeyCode::Tab)
                || key.modifiers == KeyModifiers::CONTROL
                    && matches!(key.code, KeyCode::Char('c' | 'C')))
        {
            if review.rewind.take().is_some() {
                review.reuse = None;
                review.reset();
                review.paste_blocked = false;
            } else if review.fork.take().is_some() {
                review.visible = false;
                review.paste_blocked = false;
            } else {
                menu.review = None;
            }
            self.suppress_repeat = true;
            return true;
        }
        if key.modifiers.is_empty() {
            review.scroll(key.code);
        }
        true
    }
}
