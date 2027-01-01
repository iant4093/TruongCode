//! The worker picker lists only verified metadata. Opening a bounded
//! text snapshot needs a separate action from the details screen.
//! Cancellation handles and session authority never enter the display.
use super::{AppState, Effect, NoticeKind, Overlay};
use crate::tui::app::worker_pointer::{Choice, Frame, Pointer};
use crate::tui::completions::{BuiltinCommand, SlashCommandKind};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_core::AgentMode;
use std::collections::HashMap;
use uuid::Uuid;

pub(in crate::tui) const STALE: &str = "Worker changed. Press F5 to refresh.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::tui) enum Action {
    List,
    Open(Uuid),
    Inspect(Uuid),
    History(Uuid),
    Stop(Uuid),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::tui) struct Row {
    pub(in crate::tui) id: Uuid,
    pub(in crate::tui) parent: Option<Uuid>,
    pub(in crate::tui) mode: AgentMode,
    pub(in crate::tui) created_at: i64,
    pub(in crate::tui) unknown: bool,
    pub(in crate::tui) active: bool,
    pub(in crate::tui) cancel: bool,
    pub(in crate::tui) requested: bool,
    pub(in crate::tui) cost: Option<String>,
}

impl Row {
    pub(in crate::tui) fn status(&self) -> &'static str {
        if self.requested {
            "requested"
        } else if self.active {
            "running"
        } else if self.unknown {
            "unknown"
        } else {
            "inactive"
        }
    }

    // Only the displayed columns, plus complete IDs a user can copy
    // from Selected or Details. Never search cost, title or assignment.
    fn matches(&self, query: &str) -> bool {
        fn id_matches(id: Uuid, term: &str) -> bool {
            let mut buf = [0; 36];
            let value = id.as_hyphenated().encode_lower(&mut buf);
            value[..8].contains(term) || value == term
        }
        query.split_whitespace().all(|term| {
            id_matches(self.id, term)
                || self
                    .parent
                    .map_or_else(|| "here".contains(term), |id| id_matches(id, term))
                || self.mode.as_str().contains(term)
                || self.status().contains(term)
        })
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Filter {
    text: zeroize::Zeroizing<String>,
    editing: bool,
    invalid: bool,
    readable: bool,
    origin: Option<Uuid>,
}

impl std::fmt::Debug for Filter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerFilter").finish_non_exhaustive()
    }
}

impl Filter {
    fn edit(&mut self, text: Option<&str>) {
        use zeroize::Zeroize;
        let Some(text) = text else {
            self.invalid = false;
            crate::tui::palette::erase_filter_grapheme(&mut self.text);
            return;
        };
        // One complete field fits even at 64 columns. Reject the whole
        // edit instead of leaving a match from a truncated or hidden query.
        if self.invalid || text.len() > 256 || crate::questions::has_forbidden_control(text, false)
        {
            self.text.zeroize();
            self.invalid = true;
            return;
        }
        self.text.push_str(text);
        if crate::tui::editor::sensitive_line(&self.text)
            || self.text.chars().count() > 64
            || ratatui::text::Span::raw(self.text.as_str()).width() > 44
        {
            self.text.zeroize();
            self.invalid = true;
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::tui) struct Details {
    pub(in crate::tui) id: Uuid,
    pub(in crate::tui) parents: Vec<Uuid>,
    pub(in crate::tui) offset: usize,
    pub(in crate::tui) children: usize,
    pub(in crate::tui) descendants: usize,
    pub(in crate::tui) running: usize,
    pub(in crate::tui) unknown: usize,
    pub(in crate::tui) history: Option<History>,
}

#[derive(Clone, PartialEq, Eq)]
pub(in crate::tui) struct History {
    pub(in crate::tui) lines: Vec<(&'static str, zeroize::Zeroizing<String>)>,
    pub(in crate::tui) limited: bool,
    pub(in crate::tui) from_bottom: usize,
    pub(in crate::tui) max: usize,
}

impl std::fmt::Debug for History {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("History")
            .field("count", &self.lines.len())
            .finish_non_exhaustive()
    }
}

// One entry per verified worker, never an extra repository read. Each
// status tab is independent: an inactive parent cannot hide a live worker.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Branch {
    identity: (Option<Uuid>, i64, AgentMode, bool),
    parent_on_page: Option<Uuid>,
    visible_when_open: usize,
    folded: bool,
    hidden: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Families(HashMap<Uuid, Branch>);

impl Families {
    fn rebuild(&mut self, rows: &[Row]) {
        // The inventory is parent-first, not depth-first. A descendant
        // may follow unrelated siblings or an ancestor on the other tab.
        let mut nearest = HashMap::<Uuid, [Option<Uuid>; 2]>::new();
        let mut next = HashMap::with_capacity(rows.len());
        for row in rows {
            let mut path = row
                .parent
                .and_then(|id| nearest.get(&id).copied())
                .unwrap_or_default();
            let identity = (row.parent, row.created_at, row.mode, row.active);
            let folded = self
                .0
                .get(&row.id)
                .is_some_and(|old| old.folded && old.identity == identity);
            let parent_on_page = path[usize::from(row.active)].replace(row.id);
            nearest.insert(row.id, path);
            next.insert(
                row.id,
                Branch {
                    identity,
                    parent_on_page,
                    visible_when_open: 0,
                    folded,
                    hidden: false,
                },
            );
        }
        self.0 = next;
    }

    fn apply(&mut self, rows: &[Row], reveal: Option<Uuid>) {
        // Keep the selected identity after refresh or clearing a search.
        // Expand just the path to it, preserving every other branch.
        let mut ancestor = reveal.and_then(|id| self.0.get(&id)?.parent_on_page);
        for row in rows.iter().rev() {
            if ancestor.is_none() {
                break;
            }
            if ancestor == Some(row.id) {
                if let Some(branch) = self.0.get_mut(&row.id) {
                    branch.folded = false;
                    ancestor = branch.parent_on_page;
                }
            }
        }
        for row in rows {
            let parent = self.0.get(&row.id).and_then(|b| b.parent_on_page);
            let hidden = parent
                .and_then(|id| self.0.get(&id))
                .is_some_and(|b| b.hidden || b.folded);
            if let Some(branch) = self.0.get_mut(&row.id) {
                branch.hidden = hidden;
                branch.visible_when_open = 0;
            }
        }
        // Count the rows the next Space would really expose or hide.
        // A nested fold stays folded when its parent reopens.
        for row in rows.iter().rev() {
            let Some(branch) = self.0.get_mut(&row.id) else {
                continue;
            };
            branch.folded &= branch.visible_when_open > 0;
            let count = if branch.folded {
                1
            } else {
                branch.visible_when_open + 1
            };
            if let Some(parent) = branch.parent_on_page.and_then(|id| self.0.get_mut(&id)) {
                parent.visible_when_open += count;
            }
        }
    }

    fn hidden(&self, id: Uuid) -> bool {
        self.0.get(&id).is_some_and(|b| b.hidden)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Menu {
    pub(in crate::tui) session: Uuid,
    pub(in crate::tui) prefer_busy: bool,
    pub(in crate::tui) ticket: Uuid,
    pub(in crate::tui) rows: Vec<Row>,
    pub(in crate::tui) active: bool,
    pub(in crate::tui) truncated: bool,
    pub(in crate::tui) selected: usize,
    pub(in crate::tui) page: usize,
    pub(in crate::tui) pending: Option<(Uuid, Action)>,
    filter: Filter,
    families: Families,
    pub(in crate::tui) list_revision: u64,
    pub(in crate::tui) pointer: Pointer,
    pub(in crate::tui) pointed: Option<Box<Choice>>,
    pub(in crate::tui) confirm: Option<Uuid>,
    pub(in crate::tui) details: Option<Details>,
    pub(in crate::tui) visible: bool,
    pub(in crate::tui) terminal_screen: Option<ratatui::layout::Size>,
    pub(in crate::tui) notice: Option<&'static str>,
}

impl Menu {
    pub(in crate::tui) fn filtered(&self) -> impl Iterator<Item = &Row> {
        let searching = self.filter_text().is_some();
        let query = zeroize::Zeroizing::new(self.filter.text.to_ascii_lowercase());
        self.rows.iter().filter(move |row| {
            row.active == self.active
                && (searching || !self.families.hidden(row.id))
                && !self.filter.invalid
                && (query.is_empty() || row.matches(&query))
        })
    }

    pub(in crate::tui) fn filtering(&self) -> bool {
        self.filter.editing
    }

    pub(in crate::tui) fn folded_count(&self) -> usize {
        if self.filter_text().is_some() {
            return 0;
        }
        self.rows
            .iter()
            .filter(|row| row.active == self.active && self.families.hidden(row.id))
            .count()
    }

    pub(in crate::tui) fn branch(&self, id: Uuid) -> Option<(bool, usize)> {
        let branch = self.families.0.get(&id)?;
        (self.filter_text().is_none() && !branch.hidden && branch.visible_when_open > 0)
            .then_some((branch.folded, branch.visible_when_open))
    }

    fn toggle_family(&mut self) {
        let Some(id) = self
            .row()
            .map(|row| row.id)
            .filter(|id| self.branch(*id).is_some())
        else {
            return;
        };
        if let Some(branch) = self.families.0.get_mut(&id) {
            branch.folded = !branch.folded;
        }
        self.families.apply(&self.rows, None);
        self.select_id(Some(id));
        self.list_changed();
    }

    pub(in crate::tui) fn filter_text(&self) -> Option<&str> {
        (self.filter.editing || !self.filter.text.is_empty()).then_some(self.filter.text.as_str())
    }

    pub(in crate::tui) fn invalid_filter(&self) -> bool {
        self.filter.invalid
    }

    fn select_id(&mut self, id: Option<Uuid>) {
        let selected = self.filtered().position(|r| Some(r.id) == id).unwrap_or(0);
        self.selected = selected;
    }

    // Reconcile a displayed status change without transferring a details
    // view or an armed action to the next worker matching the filter.
    pub(in crate::tui) fn reconcile_filtered(&mut self, id: Uuid) -> bool {
        if self.filter_text().is_none() || !self.rows.iter().any(|row| row.id == id) {
            return true;
        }
        self.disarm();
        self.select_id(Some(id));
        let keep = self.row().is_some_and(|row| row.id == id);
        if !keep {
            self.details = None;
        }
        keep
    }

    pub(in crate::tui) fn filter_painted(&mut self) {
        self.filter.readable = self.filter.editing && self.visible;
    }

    fn list_changed(&mut self) {
        self.disarm();
        // Additional typed characters can arrive in the same input batch.
        // Applying the filter and choosing a worker still need a fresh frame.
        self.filter.readable = self.filter.editing;
        self.list_revision = self.list_revision.wrapping_add(1);
        self.pointer.wait_for_list();
    }

    fn start_filter(&mut self) {
        self.filter.origin = self.row().map(|row| row.id);
        self.filter.editing = true;
        // Searching temporarily includes every folded descendant.
        self.select_id(self.filter.origin);
        self.list_changed();
    }

    fn finish_filter(&mut self, clear: bool) {
        let id = if clear && self.filter.editing {
            self.filter.origin
        } else {
            self.row().map(|r| r.id)
        };
        if clear || self.filter.text.trim().is_empty() {
            use zeroize::Zeroize;
            self.filter.text.zeroize();
            self.filter.invalid = false;
        }
        self.filter.editing = false;
        self.filter.origin = None;
        if self.filter_text().is_none() {
            self.families.apply(&self.rows, id);
        }
        self.select_id(id);
        self.list_changed();
    }

    pub(in crate::tui) fn edit_filter(&mut self, text: Option<&str>) {
        if !self.filter.readable
            || !self.filter.editing
            || self.pending.is_some()
            || self.confirm.is_some()
            || self.details.is_some()
        {
            return;
        }
        self.filter.edit(text);
        self.select_id(self.filter.origin);
        self.list_changed();
    }

    fn filter_key(&mut self, key: KeyEvent, painted: bool) {
        let plain = key.modifiers.is_empty();
        match key.code {
            KeyCode::Esc if plain => self.finish_filter(true),
            _ if !self.filter.readable => {}
            KeyCode::Enter if plain && painted && !self.filter.invalid => self.finish_filter(false),
            KeyCode::Backspace if plain => self.edit_filter(None),
            KeyCode::Char('u' | 'U') if key.modifiers == KeyModifiers::CONTROL => {
                use zeroize::Zeroize;
                self.filter.text.zeroize();
                self.edit_filter(None);
            }
            KeyCode::Char(c) if (key.modifiers - KeyModifiers::SHIFT).is_empty() => {
                self.edit_filter(Some(c.encode_utf8(&mut [0; 4])));
            }
            _ => {}
        }
    }
    pub(in crate::tui) fn row(&self) -> Option<&Row> {
        self.filtered().nth(self.selected)
    }
    pub(in crate::tui) fn disarm(&mut self) {
        self.confirm = None;
        self.pointer = Pointer::default();
        self.filter.readable = false;
        self.visible = false;
        self.terminal_screen = None;
    }
    pub(in crate::tui) fn check_terminal_screen(&mut self, size: ratatui::layout::Size) {
        if self.pointer.resized(size) {
            self.disarm();
        }
        if self.terminal_screen != Some(size) {
            self.terminal_screen = None;
        }
    }
    pub(in crate::tui) fn update(&mut self, rows: Vec<Row>, truncated: bool) {
        let selected = self.row().map(|r| r.id);
        // A settled worker moves filters. Follow the same verified session,
        // never whichever row now occupies its old position.
        if let Some(previous) = rows.iter().find(|r| Some(r.id) == selected) {
            self.active = previous.active;
        } else if self.rows.is_empty() {
            self.active = rows.is_empty() || rows.iter().any(|r| r.active);
        }
        self.families.rebuild(&rows);
        let reveal = selected.filter(|_| self.filter_text().is_none());
        self.families.apply(&rows, reveal);
        self.rows = rows;
        self.truncated = truncated;
        self.select_id(selected);
        self.disarm();
        self.details = None;
        self.notice = None;
        self.ticket = Uuid::new_v4();
    }
    pub(in crate::tui) fn invalidate(&mut self, message: &'static str) {
        self.disarm();
        self.pointed = None;
        self.pending = None;
        self.details = None;
        self.rows.clear();
        self.families = Families::default();
        self.filter = Filter::default();
        self.selected = 0;
        self.truncated = false;
        self.notice = Some(message);
    }
    pub(in crate::tui) fn inspect(&mut self, id: Uuid, offset: usize) -> Result<(), &'static str> {
        let row = self.row().filter(|r| r.id == id).ok_or(STALE)?;
        let mut parents = Vec::new();
        let mut current = row;
        while let Some(parent) = current.parent {
            if parents.len() >= self.rows.len() {
                return Err(STALE);
            }
            parents.push(parent);
            current = self.rows.iter().find(|r| r.id == parent).ok_or(STALE)?;
        }
        parents.push(self.session);
        let mut details = Details {
            id,
            parents,
            offset,
            children: 0,
            descendants: 0,
            running: 0,
            unknown: 0,
            history: None,
        };
        // Inventory guarantees parent-first order, including a truncated
        // prefix. Count only verified descendants, not siblings or events.
        let mut family = std::collections::HashSet::from([id]);
        for row in &self.rows {
            if let Some(parent) = row.parent.filter(|parent| family.contains(parent)) {
                family.insert(row.id);
                details.children += usize::from(parent == id);
                details.descendants += 1;
                details.running += usize::from(row.active);
                details.unknown += usize::from(row.unknown);
            }
        }
        self.details = Some(details);
        Ok(())
    }
    pub(in crate::tui) fn has_unknown(&self) -> bool {
        self.rows.iter().any(|row| row.unknown)
    }
    fn action(&mut self, action: Action) -> Vec<Effect> {
        self.disarm();
        let id = Uuid::new_v4();
        self.pointed = None;
        self.pending = Some((id, action));
        vec![Effect::Workers(id)]
    }
    pub(in crate::tui) fn pointed_inspect(&mut self, choice: Choice) -> Vec<Effect> {
        let request = self.action(Action::Inspect(choice.row.id));
        self.pointed = Some(Box::new(choice));
        request
    }
    pub(in crate::tui) fn step(&mut self, down: bool, page: bool) {
        self.disarm();
        let delta = if page { self.page.max(1) } else { 1 };
        if let Some(details) = &mut self.details {
            if let Some(history) = &mut details.history {
                history.from_bottom = if down {
                    history.from_bottom.saturating_sub(delta)
                } else {
                    history.from_bottom.saturating_add(delta).min(history.max)
                };
                return;
            }
            details.offset = if down {
                details
                    .offset
                    .saturating_add(delta)
                    .min(details.parents.len().saturating_sub(self.page))
            } else {
                details.offset.saturating_sub(delta)
            };
            return;
        }
        self.selected = if down {
            self.selected
                .saturating_add(delta)
                .min(self.filtered().count().saturating_sub(1))
        } else {
            self.selected.saturating_sub(delta)
        };
    }
}

impl AppState {
    pub(in crate::tui) fn has_workers_command(&self) -> bool {
        self.commands
            .iter()
            .any(|row| row.kind == SlashCommandKind::Builtin(BuiltinCommand::Workers))
    }

    pub(in crate::tui) fn typed_workers(&mut self) -> Option<Vec<Effect>> {
        let text = self.composer.text();
        if !text
            .split_whitespace()
            .next()?
            .eq_ignore_ascii_case("/workers")
            || !self.has_workers_command()
        {
            return None;
        }
        if !text.trim().eq_ignore_ascii_case("/workers") {
            self.push_notice(
                NoticeKind::Warning,
                "Use /workers without arguments. Your draft was kept.",
            );
            return Some(Vec::new());
        }
        Some(self.request_workers(true))
    }

    pub(in crate::tui) fn request_workers(&mut self, slash: bool) -> Vec<Effect> {
        self.suppress_repeat = true;
        let Some(session) = self.session_id else {
            return Vec::new();
        };
        if self.overlay.is_modal() || !self.prompt_available() {
            return Vec::new();
        }
        if self.worker_parent.is_some() {
            self.push_notice(
                NoticeKind::Info,
                "Use /parent to return to the primary chat.",
            );
            return Vec::new();
        }
        if slash {
            if self.composer.has_recall_draft()
                || self.composer.cursor() != self.composer.chars().len()
                || self.composer.selection().is_some()
                || self.composer.chars().iter().any(|c| c.is_control())
            {
                self.push_notice(
                    NoticeKind::Warning,
                    "Use Ctrl+P to review workers without changing this draft.",
                );
                return Vec::new();
            }
            self.composer.clear();
        }
        let mut menu = Box::new(Menu {
            session,
            ticket: Uuid::new_v4(),
            prefer_busy: false,
            rows: Vec::new(),
            active: true,
            truncated: false,
            selected: 0,
            page: 1,
            pending: None,
            filter: Filter::default(),
            families: Families::default(),
            list_revision: 0,
            pointer: Pointer::default(),
            pointed: None,
            confirm: None,
            details: None,
            visible: false,
            terminal_screen: None,
            notice: None,
        });
        let request = menu.action(Action::List);
        self.overlay = Overlay::Workers(menu);
        request
    }

    pub(in crate::tui) fn handle_workers_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let painted = Frame::reviewed(self);
        let focused =
            self.prompt_available() && !self.directory_blurred && !self.terminals.focused();
        let Overlay::Workers(menu) = &mut self.overlay else {
            return Vec::new();
        };
        // An active field owns physical keys. A mapped Select or Stop
        // must never commit a query, open a chat or begin confirmation.
        if menu.filtering()
            && menu.confirm.is_none()
            && menu.details.is_none()
            && !(key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C')))
        {
            self.suppress_repeat = true;
            if key.kind == KeyEventKind::Press
                && (key.code == KeyCode::Esc || focused && self.session_id == Some(menu.session))
            {
                menu.filter_key(key, painted);
            }
            return Vec::new();
        }
        // The confirmation has exactly one physical accept key. Never
        // transform it, or allow panel bindings to apply to a second view.
        let key = if menu.confirm.is_some() {
            key
        } else {
            let Some(key) = crate::tui::keymap::Activity::Workers.event(
                &self.keymap,
                key,
                menu.details.is_none(),
            ) else {
                self.suppress_repeat = true;
                return Vec::new();
            };
            key
        };
        let press = key.kind == KeyEventKind::Press;
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        let plain = key.modifiers.is_empty();
        let cancel = ctrl && matches!(key.code, KeyCode::Char('c' | 'C'));
        self.suppress_repeat = true;
        if let Some(id) = menu.confirm {
            if press
                && ctrl
                && matches!(key.code, KeyCode::Char('y' | 'Y'))
                && menu.visible
                && menu
                    .row()
                    .is_some_and(|row| row.id == id && row.active && row.cancel)
            {
                return menu.action(Action::Stop(id));
            }
            menu.disarm();
            return Vec::new();
        }
        if press && (plain && key.code == KeyCode::Esc || cancel) {
            if !cancel
                && menu
                    .details
                    .as_mut()
                    .and_then(|d| d.history.take())
                    .is_some()
            {
                menu.pending = None;
                menu.disarm();
                return Vec::new();
            }
            if !cancel && menu.details.take().is_some() {
                menu.pending = None;
                menu.disarm();
                return Vec::new();
            }
            if !cancel && menu.filter_text().is_some() {
                menu.finish_filter(true);
                return Vec::new();
            }
            self.close_overlay();
            self.refresh_completion_overlay();
            return Vec::new();
        }
        if menu.pending.is_some() {
            return Vec::new();
        }
        if plain
            && matches!(
                key.code,
                KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown
            )
        {
            self.suppress_repeat = false;
            menu.step(
                matches!(key.code, KeyCode::Down | KeyCode::PageDown),
                matches!(key.code, KeyCode::PageDown | KeyCode::PageUp),
            );
            return Vec::new();
        }
        if !press || !menu.visible {
            return Vec::new();
        }
        if menu.details.is_none() {
            if plain && key.code == KeyCode::Char(' ') {
                if painted && focused && Frame::reviewed_branch(menu) {
                    menu.toggle_family();
                }
                return Vec::new();
            }
            if plain && key.code == KeyCode::Char('/') {
                if painted {
                    menu.start_filter();
                }
                return Vec::new();
            }
            if menu.filter_text().is_some() && !painted {
                return Vec::new();
            }
        }
        if menu.details.is_none() && ctrl && matches!(key.code, KeyCode::Char('a' | 'A')) {
            menu.active = !menu.active;
            menu.selected = 0;
            menu.disarm();
            return Vec::new();
        }
        if let Some(details) = &mut menu.details {
            if details.history.is_some() {
                if plain && key.code == KeyCode::Tab {
                    details.history = None;
                    menu.disarm();
                    return Vec::new();
                }
                if plain && key.code == KeyCode::F(5) {
                    let id = details.id;
                    return menu.action(Action::History(id));
                }
                // Do not let a key in the text viewer open a session
                // or arm a stop request for a worker in the background.
                return Vec::new();
            }
            if plain && key.code == KeyCode::Char('t') {
                let id = details.id;
                return menu.action(Action::History(id));
            }
        }
        if plain && key.code == KeyCode::F(5) {
            let action = menu
                .details
                .as_ref()
                .map_or(Action::List, |d| Action::Inspect(d.id));
            return menu.action(action);
        }
        let Some(row) = menu.row() else {
            return Vec::new();
        };
        if plain && key.code == KeyCode::Tab {
            if menu.details.is_none() {
                return menu.action(Action::Inspect(row.id));
            }
            menu.details = None;
            menu.disarm();
            return Vec::new();
        }
        if menu.details.is_none() && plain && key.code == KeyCode::Enter {
            let action = if row.active || self.busy {
                Action::Inspect(row.id)
            } else {
                Action::Open(row.id)
            };
            return menu.action(action);
        }
        if ctrl && matches!(key.code, KeyCode::Char('d' | 'D')) && row.active && row.cancel {
            menu.confirm = Some(row.id);
            menu.visible = false;
        }
        Vec::new()
    }
}
