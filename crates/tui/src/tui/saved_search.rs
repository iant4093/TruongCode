//! A private subview of the project session picker. The normal filter,
//! pinned order and selected row stay put until a checked jump succeeds.
use super::{
    display::TranscriptDisplay,
    export::VisibleText,
    find,
    state::{AppState, Effect, Overlay, TranscriptEntry},
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_core::{AgentMode, Role};
use opencode_storage::repository::SessionRecord;
use std::{
    fmt,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use uuid::Uuid;
use zeroize::Zeroizing;

pub(super) mod scan;

pub(super) const STALE: &str = "Chat or access changed. Search again.";
pub(super) const DENIED: &str = "Saved message search is unavailable in this chat.";
const QUERY_LIMIT: usize = 160;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Scope {
    session: Uuid,
    epoch: u64,
    mode: AgentMode,
    agent: Option<String>,
    model: String,
    workspace: std::path::PathBuf,
    view: TranscriptDisplay,
    pub replay: Option<usize>,
    quiet: bool,
}

impl Scope {
    fn current(&self, state: &AppState) -> bool {
        matches!(state.overlay, Overlay::Sessions { .. })
            && state.can_change_session_scope()
            && state.session_id == Some(self.session)
            && state.transcript_epoch == self.epoch
            && state.active_agent == self.agent
            && state.mode == self.mode
            && state.model_id == self.model
            && state.workspace_root == self.workspace
            && state.view == self.view
            && state.mini_replay == self.replay
            && state.mini_quiet == self.quiet
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Hit {
    pub owner: SessionRecord,
    pub message: Uuid,
    pub part: Uuid,
    pub role: Role,
    pub created: i64,
    pub original: Zeroizing<String>,
    pub snippet: Zeroizing<String>,
}

pub(super) fn locate(state: &AppState, hit: &Hit, query: &str) -> Option<(usize, find::Focus)> {
    let visible = VisibleText::new(state);
    let mut rows = state
        .transcript
        .iter()
        .enumerate()
        .filter(|(index, entry)| match (hit.role, entry) {
            (Role::User, TranscriptEntry::User { .. }) => {
                state.prompt_rows.get(index) == Some(&hit.message)
            }
            (Role::Assistant, TranscriptEntry::Assistant { message_id, .. }) => {
                *message_id == hit.message
            }
            _ => false,
        });
    let (index, _) = rows.next()?;
    if rows.next().is_some() || visible.part(index)?.1 != hit.original.as_str() {
        return None;
    }
    Some((index, find::Focus::capture(state, index, query, 0)?))
}

pub(super) struct Pending {
    pub id: Uuid,
    pub cancelled: Arc<AtomicBool>,
    pub step: Step,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    Submit,
    Older,
    Newer,
}

/// One bookmark per page already visited. Never retain excerpts, prompt
/// bodies or titles to go back. A split chat resumes after a verified hit.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Cursor {
    pub start: usize,
    pub slot: usize,
    pub root: Uuid,
    pub after: Option<(Uuid, Uuid)>,
}

/// Positions are in the already loaded Sessions list. Preserve the actual
/// boundary records too, since a refresh can put another chat at an index.
#[derive(PartialEq, Eq)]
pub(super) struct Window {
    pub roots: Vec<Uuid>,
    pub first: (usize, SessionRecord),
    pub last: (usize, SessionRecord),
    pub older: Option<(usize, SessionRecord)>,
    pub newer: Option<(usize, SessionRecord)>,
}

impl Window {
    pub fn cursor(&self, slot: usize, after: Option<(Uuid, Uuid)>) -> Option<Cursor> {
        if let Some(&root) = self.roots.get(slot) {
            return Some(Cursor {
                start: self.first.0,
                slot,
                root,
                after,
            });
        }
        let (start, row) = self.older.as_ref()?;
        Some(Cursor {
            start: *start,
            slot: 0,
            root: row.id,
            after: None,
        })
    }
}

pub(super) struct Page {
    pub newer: Vec<Cursor>,
    pub current: Cursor,
    pub older: Option<Cursor>,
    pub window: Window,
    pub review: scan::Review,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

pub(super) struct Panel {
    pub scope: Scope,
    pub query: Zeroizing<String>,
    pub hits: Vec<Hit>,
    pub selected: usize,
    pub status: &'static str,
    pub pending: Option<Pending>,
    pub page: Option<Box<Page>>,
    pub painted: bool,
    pub detail: bool,
}

impl fmt::Debug for Panel {
    fn fmt(&self, fmt: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt.write_str("Private saved-message search")
    }
}

impl Panel {
    pub fn reset(&mut self, status: &'static str) {
        self.pending = None;
        self.page = None;
        self.painted = false;
        self.detail = false;
        self.selected = 0;
        self.hits.clear();
        self.status = status;
    }

    pub fn append(&mut self, value: &str) {
        if self.detail {
            return;
        }
        self.reset("");
        if value.len() > QUERY_LIMIT * 4
            || self.query.chars().count() + value.chars().count() > QUERY_LIMIT
            || !value.chars().all(find::safe_character)
        {
            self.status = "Use up to 160 visible characters on one line.";
            return;
        }
        self.query.push_str(value);
    }

    fn start(&mut self, step: Step) -> Vec<Effect> {
        if step != Step::Submit {
            // A page change cannot also redeem a previously selected hit.
            self.hits.clear();
            self.selected = 0;
            self.status = "";
        }
        let id = Uuid::new_v4();
        self.painted = false;
        self.pending = Some(Pending {
            id,
            step,
            cancelled: Default::default(),
        });
        vec![Effect::SavedSearch(id)]
    }

    fn key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        let fresh = key.kind == KeyEventKind::Press;
        if self.detail {
            if fresh && key.code == KeyCode::Esc {
                self.detail = false;
                self.painted = false;
            }
            return Vec::new();
        }
        if fresh && self.painted && self.pending.is_none() {
            if key.code == KeyCode::F(5) && key.modifiers.is_empty() {
                self.reset("");
                return vec![Effect::RefreshSessions];
            }
            if let Some(page) = self.page.as_ref().filter(|_| ctrl) {
                match key.code {
                    KeyCode::Char('o' | 'O') if page.older.is_some() => {
                        return self.start(Step::Older)
                    }
                    KeyCode::Char('n' | 'N') if !page.newer.is_empty() => {
                        return self.start(Step::Newer)
                    }
                    _ => {}
                }
            }
        }
        if ctrl && matches!(key.code, KeyCode::Char('u' | 'U')) {
            self.reset("");
            self.query = Zeroizing::default();
        } else if (key.modifiers - KeyModifiers::SHIFT).is_empty() {
            match key.code {
                KeyCode::Char(ch) => self.append(ch.encode_utf8(&mut [0; 4])),
                KeyCode::Backspace => {
                    self.reset("");
                    super::palette::erase_filter_grapheme(&mut self.query);
                }
                KeyCode::PageUp | KeyCode::PageDown if self.pending.is_none() => {
                    if let Some(next) =
                        super::input::picker_jump(key, self.selected, self.hits.len())
                    {
                        self.selected = next;
                        self.painted = false;
                    }
                }
                KeyCode::Up | KeyCode::Down | KeyCode::Home | KeyCode::End
                    if !self.hits.is_empty() && self.pending.is_none() =>
                {
                    let last = self.hits.len() - 1;
                    self.selected = match key.code {
                        KeyCode::Home => 0,
                        KeyCode::End => last,
                        KeyCode::Up => self.selected.saturating_sub(1),
                        _ => (self.selected + 1).min(last),
                    };
                    self.painted = false;
                }
                KeyCode::Enter
                    if fresh
                        && key.modifiers.is_empty()
                        && self.painted
                        && self.pending.is_none() =>
                {
                    if self.query.trim().chars().take(2).count() != 2 {
                        self.status = "Enter at least two characters.";
                    } else {
                        return self.start(Step::Submit);
                    }
                }
                _ => {}
            }
        }
        Vec::new()
    }
}

impl AppState {
    pub(super) fn open_saved_search(&mut self) {
        let Some(session) = self.session_id else {
            return;
        };
        if !self.can_change_session_scope() || self.mini_replay == Some(0) {
            if let Overlay::Sessions { error, .. } = &mut self.overlay {
                *error = Some(
                    if self.mini_replay == Some(0) {
                        "Saved message search is off with --no-replay."
                    } else {
                        DENIED
                    }
                    .into(),
                );
            }
            return;
        }
        self.saved_search = Some(Box::new(Panel {
            scope: Scope {
                session,
                epoch: self.transcript_epoch,
                mode: self.mode,
                agent: self.active_agent.clone(),
                model: self.model_id.clone(),
                workspace: self.workspace_root.clone(),
                view: self.view,
                replay: self.mini_replay,
                quiet: self.mini_quiet,
            },
            query: Zeroizing::default(),
            hits: Vec::new(),
            selected: 0,
            status: "",
            pending: None,
            page: None,
            painted: false,
            detail: false,
        }));
    }

    pub(super) fn current_saved_search(&self) -> Option<&Panel> {
        self.saved_search
            .as_deref()
            .filter(|panel| panel.scope.current(self))
    }

    pub(super) fn saved_search_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(panel) = self.current_saved_search() else {
            self.saved_search = None;
            return Vec::new();
        };
        if (key.code == KeyCode::Esc && !panel.detail
            || key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C' | 'g' | 'G')))
            && key.kind == KeyEventKind::Press
        {
            self.saved_search = None;
            self.suppress_repeat = true;
            return Vec::new();
        }
        self.saved_search
            .as_mut()
            .map_or_else(Vec::new, |panel| panel.key(key))
    }
}
