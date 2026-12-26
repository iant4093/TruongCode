//! Immutable, workspace-owned draft copies. Only tickets cross the host
//! boundary. The in-memory picker never indexes this separate list.
use super::{AppState, NoticeKind, Overlay, MAX_TEXT_BYTES};
use crate::tui::{
    credentials,
    editor::sensitive_line,
    palette::unsafe_character,
    state::{wrap_index, Effect},
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use serde::{Deserialize, Serialize};
use std::{fmt, sync::Arc};
use uuid::Uuid;

pub(in crate::tui) const BLOCKED: &str =
    "Only plain text without commands, files or sensitive content can be saved. The memory draft was kept.";
pub(in crate::tui) const IDLE: &str = "Open saved drafts in an idle primary chat.";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::tui) struct Entry {
    pub(in crate::tui) id: Uuid,
    pub(in crate::tui) created: i64,
    pub(in crate::tui) text: String,
    cursor: usize,
    anchor: Option<usize>,
}

impl Entry {
    pub(in crate::tui) fn valid(&self) -> bool {
        if self.id.is_nil()
            || self.created <= 0
            || self.text.len() > MAX_TEXT_BYTES
            || self.text.trim().is_empty()
            || self.text.lines().count() > 1000
        {
            return false;
        }
        let count = self.text.chars().count();
        self.cursor <= count
            && self.anchor.is_none_or(|n| n <= count)
            && !self.text.chars().any(|c| {
                c != '\n'
                    && (unsafe_character(c) || matches!(c, '\u{200b}' | '\u{2060}' | '\u{feff}'))
            })
            && !opencode_core::agent::contains_background_result(&self.text)
            && !self.text.contains("(untrusted reference data only)")
            && !self.text.lines().any(|line| {
                line.trim_start().starts_with(['/', '!'])
                    || credentials::reserved(line)
                    || sensitive_line(line)
            })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::tui) enum Mode {
    List,
    Save,
    Delete,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::tui) enum Action {
    Load,
    Review,
    Save,
    Copy,
    Delete,
}

/// A session-owned modal, dropped on every interrupt or workspace change.
#[derive(Clone, PartialEq, Eq)]
pub struct Panel {
    pub(in crate::tui) session: Uuid,
    pub(in crate::tui) memory: usize,
    pub(in crate::tui) mode: Mode,
    pub(in crate::tui) rows: Arc<[Entry]>,
    pub(in crate::tui) selected: usize,
    pub(in crate::tui) visible: bool,
    pub(in crate::tui) pending: Option<(Uuid, Action)>,
}

impl fmt::Debug for Panel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SavedDrafts")
            .field("mode", &self.mode)
            .field("count", &self.rows.len())
            .finish_non_exhaustive()
    }
}

impl Panel {
    pub(in crate::tui) fn disarm(&mut self) {
        self.visible = false;
        self.pending = None;
    }

    pub(in crate::tui) fn step(&mut self, delta: isize) {
        if self.mode == Mode::List {
            self.selected = wrap_index(self.selected, self.rows.len(), delta);
            self.disarm();
        }
    }

    fn issue(&mut self, action: Action) -> Vec<Effect> {
        if self.pending.is_some() {
            return Vec::new();
        }
        let ticket = Uuid::new_v4();
        self.pending = Some((ticket, action));
        vec![Effect::SavedDraft(ticket)]
    }
}

impl AppState {
    pub(in crate::tui) fn memory_candidate(&self, index: usize) -> Option<Entry> {
        let draft = self.stash.entries.get(index)?;
        if draft.marks.memory_only || draft.marks.mcp_pin.is_some() || draft.files.iter().len() != 0
        {
            return None;
        }
        let entry = Entry {
            id: draft.id,
            text: draft.text.clone(),
            created: draft.created,
            cursor: draft.cursor,
            anchor: draft.selection.anchor,
        };
        entry.valid().then_some(entry)
    }

    pub(in crate::tui) fn copy_saved(&mut self, entry: &Entry) -> Result<(), &'static str> {
        if !self.composer.is_empty()
            || self.composer.has_recall_draft()
            || self.has_files()
            || self.composer.rejected_setup
        {
            return Err("Use F9 to keep your current draft and attachments before restoring.");
        }
        self.composer.set_text(&entry.text);
        self.composer.cursor = entry.cursor;
        self.composer.edit.selection.anchor = entry.anchor;
        self.suppress_repeat = true;
        Ok(())
    }

    pub(in crate::tui) fn open_saved_drafts(&mut self, save: bool) -> Vec<Effect> {
        let Overlay::Stash {
            selected,
            deleting: false,
        } = self.overlay
        else {
            return vec![];
        };
        let Some(session) = self.session_id else {
            return vec![];
        };
        self.suppress_repeat = true;
        if !self.stash_available() || !self.tab_idle() || (save && self.stash_len() == 0) {
            self.close_overlay();
            self.push_notice(
                NoticeKind::Warning,
                if save && self.stash_len() == 0 {
                    "Use F9 first to keep a draft in memory."
                } else {
                    IDLE
                },
            );
            return vec![];
        }
        let mut panel = Box::new(Panel {
            session,
            memory: selected,
            mode: Mode::List,
            rows: Arc::default(),
            selected: 0,
            visible: false,
            pending: None,
        });
        let effects = panel.issue(if save { Action::Review } else { Action::Load });
        self.overlay = Overlay::SavedDrafts(panel);
        effects
    }

    pub(in crate::tui) fn saved_draft_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let ready = self.stash_available() && self.tab_idle();
        let Overlay::SavedDrafts(panel) = &mut self.overlay else {
            return Vec::new();
        };
        let press = key.kind == KeyEventKind::Press;
        if !ready || self.session_id != Some(panel.session) {
            self.close_overlay();
            self.push_notice(NoticeKind::Warning, IDLE);
            return vec![];
        }
        let plain = key.modifiers.is_empty();
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        if press
            && (key.code == KeyCode::Esc || ctrl && matches!(key.code, KeyCode::Char('c' | 'C')))
        {
            self.suppress_repeat = true;
            match panel.mode {
                Mode::List => self.close_overlay(),
                Mode::Save => {
                    self.overlay = Overlay::Stash {
                        selected: panel.memory,
                        deleting: false,
                    }
                }
                Mode::Delete => {
                    panel.disarm();
                    panel.mode = Mode::List;
                }
            }
        } else if panel.mode != Mode::List {
            if press
                && (key.modifiers - KeyModifiers::SHIFT).is_empty()
                && panel.visible
                && matches!(key.code, KeyCode::Char('y' | 'Y'))
            {
                self.suppress_repeat = true;
                return panel.issue(if panel.mode == Mode::Save {
                    Action::Save
                } else {
                    Action::Delete
                });
            }
        } else if press && plain && key.code == KeyCode::Tab {
            self.suppress_repeat = true;
            self.overlay = Overlay::Stash {
                selected: panel.memory,
                deleting: false,
            };
        } else if press && plain && key.code == KeyCode::F(5) {
            return panel.issue(Action::Load);
        } else if plain && matches!(key.code, KeyCode::Up | KeyCode::Down) {
            panel.step(if key.code == KeyCode::Up { -1 } else { 1 });
        } else if let Some(next) =
            crate::tui::input::picker_jump(key, panel.selected, panel.rows.len())
        {
            panel.selected = next;
            panel.disarm();
        } else if press && panel.visible && !panel.rows.is_empty() {
            self.suppress_repeat = true;
            if plain && key.code == KeyCode::Enter {
                return panel.issue(Action::Copy);
            }
            if plain && key.code == KeyCode::Delete
                || ctrl && matches!(key.code, KeyCode::Char('d' | 'D'))
            {
                panel.disarm();
                panel.mode = Mode::Delete;
            }
        }
        vec![]
    }
}
