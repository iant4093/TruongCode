//! Read-only step inspector. Index only entries in the transcript the user
//! opened. The rest of a Mini session, tool arguments and prompts stay out.
use crate::tui::{
    mini,
    state::{AppState, NoticeKind, Overlay, TranscriptEntry},
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::{collections::HashSet, sync::Arc};
use uuid::Uuid;

use super::{adapter, context_tokens, money, percent, Report};

/// Selection holds transcript coordinates only. Usage stays with its chat.
#[derive(Clone, PartialEq)]
pub struct History {
    owner: Uuid,
    epoch: u64,
    quiet: bool,
    rows: Arc<[(usize, Uuid)]>,
    pub(in crate::tui) selected: usize,
    pub(in crate::tui) estimate_open: bool,
}

impl std::fmt::Debug for History {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("History")
            .field("steps", &self.rows.len())
            .finish_non_exhaustive()
    }
}

fn target(entry: &TranscriptEntry, hidden: Option<&HashSet<Uuid>>) -> Option<Uuid> {
    match entry {
        TranscriptEntry::Assistant { message_id, text }
            if !text.trim().is_empty() && !hidden.is_some_and(|ids| ids.contains(message_id)) =>
        {
            Some(*message_id)
        }
        // Quiet Mini withholds normal tool cards. Never reveal them by
        // selecting a step, even when the user can inspect tools separately.
        TranscriptEntry::Tool(card) if hidden.is_none() => card.message_id,
        _ => None,
    }
}

impl History {
    pub(in crate::tui) fn valid(&self, state: &AppState) -> bool {
        state.session_id == Some(self.owner)
            && state.transcript_epoch == self.epoch
            && state.quiet_mini() == self.quiet
            && state.prompt_available()
    }

    pub(in crate::tui) fn len(&self) -> usize {
        self.rows.len()
    }

    pub(in crate::tui) fn estimate(
        &self,
        state: &AppState,
    ) -> Option<opencode_core::agent::ContextEstimate> {
        if !self.valid(state) || state.worker_parent.is_some() {
            return None;
        }
        let (_, id) = self.rows.get(self.selected)?;
        let estimate = state.usage.reports.get(id)?.estimate.as_deref()?;
        self.destination(state)?;
        Some(*estimate)
    }

    pub(in crate::tui) fn scroll(&mut self, delta: isize) {
        self.estimate_open = false;
        self.selected = self
            .selected
            .saturating_add_signed(delta)
            .min(self.len().saturating_sub(1));
    }

    fn destination(&self, state: &AppState) -> Option<usize> {
        let &(index, id) = self.rows.get(self.selected)?;
        let current = state.transcript.get(index)?;
        let hidden = self
            .quiet
            .then(|| mini::quiet::hidden(state, 0, state.transcript.len()));
        (target(current, hidden.as_ref()) == Some(id) && state.usage.has_report(id))
            .then_some(index)
    }

    pub(in crate::tui) fn sample<'a>(&self, state: &'a AppState, row: usize) -> Option<Sample<'a>> {
        let (_, id) = self.rows.get(row)?;
        let report = state.usage.reports.get(id)?;
        Some(Sample { report })
    }
}

pub(in crate::tui) struct Sample<'a> {
    report: &'a Report,
}

impl Sample<'_> {
    pub(in crate::tui) fn label(&self) -> &str {
        self.report
            .profile
            .as_ref()
            .map_or("Unknown model", |profile| profile.label.as_ref())
    }

    pub(in crate::tui) fn cost(&self) -> String {
        self.report
            .cost
            .map_or_else(|| "—".into(), |cost| money(cost, 4))
    }

    pub(in crate::tui) fn context(&self) -> Option<u64> {
        let profile = self.report.profile.as_ref()?;
        let usage = self.report.usage;
        let count = context_tokens(adapter(profile.kind), usage);
        (count > u64::from(usage.output_tokens)).then_some(count)
    }

    pub(in crate::tui) fn window(&self) -> Option<u64> {
        self.report
            .profile
            .as_ref()
            .map(|p| u64::from(p.window))
            .filter(|&w| w > 0)
    }

    pub(in crate::tui) fn rate(&self) -> String {
        self.context()
            .zip(self.window())
            .map_or_else(|| "—".to_owned(), |(n, w)| percent(n, w))
    }

    pub(in crate::tui) fn usage(&self) -> (Option<u64>, u32, u32, u32) {
        let u = self.report.usage;
        let input = self
            .context()
            .map(|count| count.saturating_sub(u64::from(u.output_tokens)));
        (
            input,
            u.output_tokens,
            u.cache_read_tokens,
            u.cache_write_tokens,
        )
    }
}

impl AppState {
    pub(in crate::tui) fn open_usage_history(&mut self) {
        self.suppress_repeat = true;
        let Some(owner) = self.session_id else { return };
        if self.overlay.is_modal() || !self.prompt_available() {
            return;
        }
        if self.composer.has_recall_draft()
            || self.composer.cursor() != self.composer.chars().len()
            || self.composer.chars().iter().any(|ch| ch.is_control())
        {
            self.push_notice(
                NoticeKind::Warning,
                "Keep the draft here. Use /status history on a separate line.",
            );
            return;
        }
        self.composer.clear();
        self.show_usage_history(owner);
    }

    /// Only a typed slash command consumes the composer. Palette entries
    /// and shortcuts keep the original draft, selection and recall state.
    pub(in crate::tui) fn show_usage_history(&mut self, owner: Uuid) {
        if self.session_id != Some(owner) || self.overlay.is_modal() || !self.prompt_available() {
            return;
        }
        self.suppress_repeat = true;
        let quiet = self.quiet_mini();
        let hidden = quiet.then(|| mini::quiet::hidden(self, 0, self.transcript.len()));
        let mut seen = HashSet::new();
        let mut rows: Vec<_> = self
            .transcript
            .iter()
            .enumerate()
            .filter_map(|(i, entry)| {
                let id = target(entry, hidden.as_ref())?;
                (self.usage.has_report(id) && seen.insert(id)).then_some((i, id))
            })
            .collect();
        rows.reverse();
        self.overlay = Overlay::UsageHistory(Box::new(History {
            owner,
            epoch: self.transcript_epoch,
            quiet,
            rows: rows.into(),
            selected: 0,
            estimate_open: false,
        }));
    }

    pub(in crate::tui) fn usage_history_key(&mut self, key: KeyEvent) {
        let Overlay::UsageHistory(menu) = &self.overlay else {
            return;
        };
        let plain = key.modifiers.is_empty();
        if !menu.valid(self)
            || (plain && key.code == KeyCode::Esc)
            || (key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C')))
        {
            self.close_overlay();
            self.suppress_repeat = true;
            return;
        }
        if !plain {
            return;
        }
        let delta = match key.code {
            KeyCode::Up | KeyCode::Char('k') => -1,
            KeyCode::Down | KeyCode::Char('j') => 1,
            KeyCode::PageUp => -8,
            KeyCode::PageDown => 8,
            KeyCode::Home => isize::MIN,
            KeyCode::End => isize::MAX,
            KeyCode::Tab if key.kind == KeyEventKind::Press => {
                if menu.estimate_open || menu.estimate(self).is_some() {
                    if let Overlay::UsageHistory(next) = &mut self.overlay {
                        next.estimate_open = !next.estimate_open;
                    }
                    self.suppress_repeat = true;
                }
                return;
            }
            KeyCode::Enter if key.kind == KeyEventKind::Press => {
                if let Some(index) = menu.destination(self) {
                    self.close_overlay();
                    self.jump_to_entry(index);
                } else if menu.len() != 0 {
                    self.close_overlay();
                }
                self.suppress_repeat = true;
                return;
            }
            _ => return,
        };
        self.move_overlay_selection(delta);
    }
}

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;
