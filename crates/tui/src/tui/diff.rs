//! Read-only copies of completed tool diffs or an explicit Git comparison.
//! Reviewed markers are local to one occurrence in the current view.
use std::path::PathBuf;

use super::{AppState, Effect, NoticeKind, Overlay};
use crate::tui::{
    completions::{BuiltinCommand, SlashCommandKind},
    display::{DiffLayout, Setting},
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_storage::review::ReviewSource;
use uuid::Uuid;

#[path = "diff/parse.rs"]
mod parse;
pub(in crate::tui) use parse::git::{git_path, GitChanges};

#[derive(Clone, PartialEq)]
pub(super) struct Origin {
    pub(super) session: Uuid,
    workspace: PathBuf,
}

fn builtin(name: &str) -> Option<&'static str> {
    match name {
        "write" => Some("write"),
        "edit" => Some("edit"),
        "apply_patch" => Some("apply_patch"),
        _ => None,
    }
}

impl Origin {
    pub(super) fn start(state: &AppState, session: Uuid, name: &str) -> Option<Self> {
        builtin(name)?;
        (state.session_id == Some(session) && state.worker_parent.is_none()).then(|| Self {
            session,
            workspace: state.workspace_root.clone(),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::tui) enum Kind {
    Hunk,
    Context,
    Add,
    Remove,
}

#[derive(Clone, PartialEq)]
pub(in crate::tui) struct Row {
    pub kind: Kind,
    pub text: String,
    pub old: Option<u32>,
    pub new: Option<u32>,
    lane: usize,
}

type Pair = (Option<usize>, Option<usize>);

#[derive(Clone, PartialEq)]
pub(in crate::tui) struct File {
    pub path: String,
    pub operation: &'static str,
    pub source: &'static str,
    pub added: usize,
    pub removed: usize,
    pub hidden: usize,
    longest: usize,
    pub reviewed: bool,
    pub rows: Vec<Row>,
    pub pairs: Vec<Pair>,
}

impl File {
    pub(in crate::tui) fn length(&self, split: bool) -> usize {
        if split {
            self.pairs.len()
        } else {
            self.rows.len()
        }
    }
    pub(in crate::tui) fn position(&self, split: bool, cursor: usize) -> usize {
        if split {
            self.rows.get(cursor).map_or(0, |row| row.lane)
        } else {
            cursor
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct Menu {
    origin: Origin,
    pub(in crate::tui) source: ReviewSource,
    pub(in crate::tui) pending: Option<Uuid>,
    pub(in crate::tui) loading: Option<std::sync::Arc<Uuid>>,
    pub(in crate::tui) files: Vec<File>,
    pub(in crate::tui) omitted: usize,
    pub(in crate::tui) limited: bool,
    pub(in crate::tui) selected: usize,
    pub(in crate::tui) cursor: usize,
    pub(in crate::tui) offset: usize,
    pub(in crate::tui) layout: DiffLayout,
    pub(in crate::tui) tree: bool,
    pub(in crate::tui) help: bool,
    pub(in crate::tui) page: usize,
    pub(in crate::tui) side_by_side: bool,
    first_g: bool,
}

impl std::fmt::Debug for Menu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveChanges").finish_non_exhaustive()
    }
}

impl Menu {
    pub(in crate::tui) fn current(&self) -> Option<&File> {
        self.files.get(self.selected)
    }

    pub(in crate::tui) fn session(&self) -> Uuid {
        self.origin.session
    }

    pub(in crate::tui) fn scroll(&mut self, down: bool, distance: usize) {
        let Some(file) = self.current().filter(|_| !self.help) else {
            return;
        };
        let last = file.length(self.side_by_side).saturating_sub(1);
        let current = file.position(self.side_by_side, self.cursor);
        let next = if down {
            current.saturating_add(distance).min(last)
        } else {
            current.saturating_sub(distance)
        };
        self.cursor = if self.side_by_side {
            file.pairs
                .get(next)
                .and_then(|(a, b)| a.or(*b))
                .unwrap_or(0)
        } else {
            next
        };
    }

    fn file(&mut self, next: bool) {
        let count = self.files.len();
        if count == 0 {
            return;
        }
        self.selected = (self.selected + if next { 1 } else { count - 1 }) % count;
        self.cursor = 0;
        self.offset = 0;
        self.page = 0;
    }

    fn hunk(&mut self, next: bool) {
        let Some(file) = self.current() else { return };
        let mut positions = file
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| (row.kind == Kind::Hunk).then_some(i));
        self.cursor = if next {
            positions.find(|i| *i > self.cursor).unwrap_or(0)
        } else {
            let last = positions.clone().next_back();
            positions.rfind(|i| *i < self.cursor).or(last).unwrap_or(0)
        };
        self.offset = 0;
    }

    fn key(&mut self, key: KeyEvent) {
        use KeyCode::*;
        let plain = key.modifiers.is_empty();
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        let alt = key.modifiers == KeyModifiers::ALT;
        let letter = plain || key.modifiers == KeyModifiers::SHIFT;
        let press = key.kind == KeyEventKind::Press;
        let g = std::mem::take(&mut self.first_g);
        if press && letter && matches!(key.code, Char('?')) {
            self.help = !self.help;
            return;
        }
        if self.help || self.pending.is_some() || self.loading.is_some() {
            return;
        }
        let page = self.page.max(1);
        if ctrl {
            match key.code {
                Char('f' | 'b') => self.scroll(key.code == Char('f'), page),
                Char('d' | 'u') => self.scroll(key.code == Char('d'), (page / 2).max(1)),
                _ => {}
            }
        } else if alt && matches!(key.code, Up | Down) {
            self.file(key.code == Down);
        } else if letter && key.code == Char('G') {
            self.scroll(true, usize::MAX);
        } else if plain {
            match key.code {
                Down | Char('j') => self.scroll(true, 1),
                Up | Char('k') => self.scroll(false, 1),
                PageDown | PageUp => self.scroll(key.code == PageDown, page),
                Home => self.cursor = 0,
                End => self.scroll(true, usize::MAX),
                Char('g') if g => self.cursor = 0,
                Char('g') => self.first_g = true,
                Char('n' | 'p') => self.file(key.code == Char('n')),
                Char('[' | ']') => self.hunk(key.code == Char(']')),
                Left => self.offset = self.offset.saturating_sub(8),
                Right => {
                    let last = self.current().map(|file| file.longest).unwrap_or(0);
                    if self.offset + 8 < last {
                        self.offset += 8;
                    }
                }
                Char('m') if press && self.page != 0 => {
                    if let Some(file) = self.files.get_mut(self.selected).filter(|f| f.hidden == 0)
                    {
                        file.reviewed = !file.reviewed;
                    }
                }
                Char('v') if press => {
                    // Auto follows resize until the user chooses a layout
                    // for this review. Toggle from the visible columns.
                    self.layout = match self.layout {
                        DiffLayout::Auto if self.side_by_side => DiffLayout::Unified,
                        DiffLayout::Split => DiffLayout::Unified,
                        _ => DiffLayout::Split,
                    };
                }
                Char('b') if press => self.tree = !self.tree,
                _ => {}
            }
        }
    }
}

impl AppState {
    pub(in crate::tui) fn native_diff(&self, text: &str) -> bool {
        text.split_whitespace()
            .next()
            .is_some_and(|name| name.eq_ignore_ascii_case("/diff"))
            && self
                .commands
                .iter()
                .any(|cmd| cmd.kind == SlashCommandKind::Builtin(BuiltinCommand::Diff))
    }

    pub(in crate::tui) fn typed_diff(&mut self) -> Option<Vec<Effect>> {
        let text = self.composer.text();
        if !self.native_diff(&text) {
            return None;
        }
        let mut args = text.split_whitespace().skip(1);
        match (args.next(), args.next()) {
            (None, None) => Some(self.request_diff(true)),
            (Some(scope), None) if scope.eq_ignore_ascii_case("worktree") => {
                Some(self.request_diff_source(true, ReviewSource::Uncommitted))
            }
            (Some(scope), None) if scope.eq_ignore_ascii_case("branch") => {
                Some(self.request_diff_source(true, ReviewSource::Branch))
            }
            _ => {
                self.push_notice(
                    NoticeKind::Warning,
                    "Use /diff, /diff worktree or /diff branch. No files are opened.",
                );
                Some(Vec::new())
            }
        }
    }

    pub(in crate::tui) fn request_diff(&mut self, slash: bool) -> Vec<Effect> {
        self.request_diff_source(slash, ReviewSource::Session)
    }

    pub(in crate::tui) fn request_diff_source(
        &mut self,
        slash: bool,
        source: ReviewSource,
    ) -> Vec<Effect> {
        let Some(session) = self.session_id else {
            return Vec::new();
        };
        if self.overlay.is_modal() || !self.prompt_available() || !self.native_diff("/diff") {
            return Vec::new();
        }
        self.suppress_repeat = true;
        if self.worker_parent.is_some() {
            self.worker_notice();
            return Vec::new();
        }
        if source != ReviewSource::Session && !self.tab_idle() {
            self.push_notice(
                NoticeKind::Info,
                "Wait for the active turn before reviewing Git changes.",
            );
            return Vec::new();
        }
        if self.view.hide_tool_details {
            self.push_notice(
                NoticeKind::Info,
                "Tool details are hidden. Press F7 before reviewing changes.",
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
                    "Use Ctrl+P to review changes without changing this draft.",
                );
                return Vec::new();
            }
            self.composer.clear();
        }
        let id = Uuid::new_v4();
        self.overlay = Overlay::Diff(Box::new(Menu {
            origin: Origin {
                session,
                workspace: self.workspace_root.clone(),
            },
            pending: Some(id),
            source,
            loading: None,
            files: vec![],
            omitted: 0,
            limited: false,
            selected: 0,
            cursor: 0,
            offset: 0,
            layout: self.view.diff_layout,
            tree: self.view.diff_tree,
            side_by_side: false,
            page: 0,
            first_g: false,
            help: false,
        }));
        vec![Effect::Diff(id)]
    }

    pub(in crate::tui) fn displayed_diff(&self) -> Option<&Menu> {
        let Overlay::Diff(menu) = &self.overlay else {
            return None;
        };
        (self.session_id == Some(menu.session())
            && self.workspace_root == menu.origin.workspace
            && self.worker_parent.is_none()
            && !self.view.hide_tool_details
            && (menu.source == ReviewSource::Session || self.tab_idle())
            && self.prompt_available())
        .then_some(menu)
    }

    pub(in crate::tui) fn handle_diff_key(&mut self, key: KeyEvent) {
        let plain = key.modifiers.is_empty();
        let hide = plain && key.code == KeyCode::F(7);
        let close = plain && matches!(key.code, KeyCode::Esc | KeyCode::Char('q'))
            || key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C'));
        self.suppress_repeat = hide || close;
        if (close || hide) && key.kind != KeyEventKind::Press {
            return;
        }
        if close && plain && self.displayed_diff().is_some_and(|menu| menu.help) {
            if let Overlay::Diff(menu) = &mut self.overlay {
                menu.help = false;
            }
        } else if close || hide || self.displayed_diff().is_none() {
            self.close_overlay();
            if hide {
                self.change_view(Setting::Tools, false);
            }
            self.refresh_completion_overlay();
        } else if let Overlay::Diff(menu) = &mut self.overlay {
            menu.key(key);
        }
    }
}
