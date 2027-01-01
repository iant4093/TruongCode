//! Read-only copies of completed tool diffs or an explicit Git comparison.
//! Reviewed markers are local to one occurrence in the current view.
use std::path::PathBuf;

use super::{AppState, Effect, NoticeKind, Overlay};
use crate::tui::{
    completions::{BuiltinCommand, SlashCommandKind},
    display::{DiffLayout, Setting},
    keymap::{Action as Shortcut, Keymap},
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_storage::review::{ReviewPath, ReviewSource};
use uuid::Uuid;

#[path = "diff/bases.rs"]
pub(in crate::tui) mod bases;
#[path = "diff/chat.rs"]
pub(in crate::tui) mod chat;
#[path = "diff/files.rs"]
pub(in crate::tui) mod files;
#[path = "diff/find.rs"]
pub(in crate::tui) mod find;
#[path = "diff/image.rs"]
pub(in crate::tui) mod image;
#[path = "diff/parse.rs"]
mod parse;
#[path = "diff/review.rs"]
pub(in crate::tui) mod review;
#[path = "diff/wrap.rs"]
pub(in crate::tui) mod wrap;
pub(in crate::tui) use parse::git::{git_path, GitChanges};
pub(super) use parse::PatchHeading;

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
    pub(super) fn current(&self, state: &AppState) -> bool {
        state.worker_parent.is_none()
            && state.session_id == Some(self.session)
            && state.workspace_root == self.workspace
    }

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
    // Exact end of displayed source, before any annotation. Headers and
    // substitutions for concealed lines contribute no searchable bytes.
    searchable: usize,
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
    pub(in crate::tui) raster: Option<image::Raster>,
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
    pub(in crate::tui) path_filter: Option<ReviewPath>,
    pub(in crate::tui) preferred: bool,
    pub(in crate::tui) failed: bool,
    pub(in crate::tui) automatic:
        Option<Box<(opencode_storage::git_review::CommittedRevision, String)>>,
    pub(in crate::tui) working: Option<std::sync::Arc<crate::cli::committed::WorkingReceipt>>,
    // Both local scopes share the same diff parser and authorization.
    // Only a visible prompt can delimit the most recent turn.
    pub(in crate::tui) last_turn: bool,
    pub(in crate::tui) choosing_turn: bool,
    turn_start: Option<usize>,
    draft: Option<review::Intent>,
    owner: Option<std::sync::Arc<bases::Owner>>,
    pub(in crate::tui) preview: Option<Box<image::Window>>,
    image_press: Option<(ratatui::layout::Rect, usize)>,
    pub(in crate::tui) pending: Option<Uuid>,
    pub(in crate::tui) loading: Option<std::sync::Arc<Uuid>>,
    pub(in crate::tui) files: Vec<File>,
    pub(in crate::tui) saved: bool,
    pub(in crate::tui) omitted: usize,
    pub(in crate::tui) limited: bool,
    pub(in crate::tui) selected: usize,
    pub(in crate::tui) cursor: usize,
    pub(in crate::tui) offset: usize,
    pub(in crate::tui) layout: DiffLayout,
    pub(in crate::tui) tree: bool,
    pub(in crate::tui) chat: chat::Pane,
    pub(in crate::tui) prefer_chat: bool,
    pub(in crate::tui) continuous: bool,
    pub(in crate::tui) wrap: bool,
    pub(in crate::tui) flow: wrap::Flow,
    pub(in crate::tui) anchor: usize,
    pub(in crate::tui) filter: Option<files::Filter>,
    pub(in crate::tui) find: Option<Box<find::Find>>,
    pub(in crate::tui) bases: Option<bases::Picker>,
    pub(in crate::tui) base: Option<bases::Base>,
    pub(in crate::tui) painted: files::Painted,
    pub(in crate::tui) confirm: Option<usize>,
    pub(in crate::tui) choice: Option<ReviewSource>,
    pub(in crate::tui) visible_choice: Option<ReviewSource>,
    pub(in crate::tui) help: bool,
    pub(in crate::tui) help_row: usize,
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
    pub(in crate::tui) fn check_preference(&mut self, current: ReviewSource, saved: ReviewSource) {
        self.preferred = false;
        if self.source != current || self.source != saved {
            self.source = ReviewSource::Session;
            self.draft = None;
        }
    }

    pub(in crate::tui) fn current(&self) -> Option<&File> {
        self.files.get(self.selected)
    }

    pub(in crate::tui) fn session(&self) -> Uuid {
        self.origin.session
    }

    /// The file header is a physical row between files, never a cursor
    /// target. Empty changes such as a rename still have one selectable row.
    pub(in crate::tui) fn scroll(&mut self, down: bool, mut distance: usize) {
        if self.preview.is_some() {
            return;
        }
        self.image_press = None;
        if self.scroll_files(down, distance)
            || self.help
            || self.choice.is_some()
            || self.current().is_none()
        {
            return;
        }
        let split = self.side_by_side;
        let mut index = self.selected;
        let mut line = self.flow.position(self, split);
        loop {
            let last = self
                .flow
                .len(index, &self.files[index], split)
                .saturating_sub(1);
            let available = if down {
                last.saturating_sub(line)
            } else {
                line
            };
            let step = distance.min(available);
            line = if down { line + step } else { line - step };
            if !self.continuous
                || step == distance
                || (down && index + 1 == self.files.len())
                || (!down && index == 0)
            {
                break;
            }
            distance = distance.saturating_sub(step + 2);
            if down {
                index += 1;
                line = 0;
            } else {
                index -= 1;
                line = self
                    .flow
                    .len(index, &self.files[index], split)
                    .saturating_sub(1);
            }
        }
        self.select(index);
        if let Some(part) = self
            .flow
            .line(index, line)
            .and_then(|line| line.selection(self.cursor))
        {
            self.cursor = part.row;
            self.anchor = part.bytes.start;
            return;
        }
        let file = &self.files[index];
        if file.position(split, self.cursor) != line {
            self.anchor = 0;
            self.cursor = if split {
                file.pairs
                    .get(line)
                    .and_then(|(a, b)| a.or(*b))
                    .unwrap_or(0)
            } else {
                line
            };
        }
    }

    fn select(&mut self, index: usize) {
        if index != self.selected {
            self.selected = index;
            self.anchor = 0;
            self.offset = 0;
            self.page = 0;
            self.cursor = 0;
        }
    }

    fn file(&mut self, next: bool) {
        let count = self.files.len();
        if count == 0 {
            return;
        }
        self.select((self.selected + if next { 1 } else { count - 1 }) % count);
        self.cursor = 0;
        self.anchor = 0;
        self.offset = 0;
        self.page = 0;
    }

    fn hunk(&mut self, next: bool) {
        let here = (self.selected, self.cursor);
        let target = {
            let mut positions =
                self.files
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| self.continuous || *i == self.selected)
                    .flat_map(|(index, file)| {
                        file.rows.iter().enumerate().filter_map(move |(i, row)| {
                            (row.kind == Kind::Hunk).then_some((index, i))
                        })
                    });
            if next {
                let first = positions.clone().next();
                positions.find(|p| *p > here).or(first)
            } else {
                let last = positions.clone().next_back();
                positions.rfind(|p| *p < here).or(last)
            }
        };
        if let Some((file, row)) = target {
            self.select(file);
            self.cursor = row;
            self.anchor = 0;
            self.offset = 0;
        }
    }

    pub(in crate::tui) const SOURCES: [ReviewSource; 4] = [
        ReviewSource::Session,
        ReviewSource::Uncommitted,
        ReviewSource::Branch,
        ReviewSource::Committed,
    ];

    pub(in crate::tui) fn sources(&self) -> impl Iterator<Item = (ReviewSource, bool)> {
        Self::SOURCES
            .into_iter()
            .map(|source| (source, false))
            .chain(
                (self.turn_start.is_some() || self.last_turn)
                    .then_some((ReviewSource::Session, true)),
            )
    }

    fn choose(&mut self, key: KeyEvent) {
        use KeyCode::*;
        let Some(source) = self.choice else { return };
        let plain = key.modifiers.is_empty();
        let prev = plain && matches!(key.code, Up | Char('k'))
            || key.code == BackTab && key.modifiers == KeyModifiers::SHIFT;
        let next = plain && matches!(key.code, Down | Tab | Char('j'));
        if plain && key.code == Char('d') && key.kind == KeyEventKind::Press {
            self.choice = None;
        } else if prev || next {
            let index = self
                .sources()
                .position(|row| row == (source, self.choosing_turn))
                .unwrap_or(0);
            let len = self.sources().count();
            let step = if prev { len - 1 } else { 1 };
            let mut next = (index + step) % len;
            // Preserve the quick Tab cycle for existing review scopes.
            // Arrows and j/k visit every row, including committed history.
            if matches!(key.code, Tab | BackTab)
                && self.sources().nth(next) == Some((ReviewSource::Committed, false))
            {
                next = (next + step) % len;
            }
            let row = self.sources().nth(next);
            if let Some((source, last)) = row {
                self.choice = Some(source);
                self.choosing_turn = last;
            }
        } else {
            return;
        }
        self.visible_choice = None;
    }

    fn key(&mut self, key: KeyEvent, action: Option<Shortcut>, keys: &Keymap) {
        use Shortcut::*;
        let plain = key.modifiers.is_empty();
        let press = key.kind == KeyEventKind::Press;
        let g = std::mem::take(&mut self.first_g);
        if self.choice.is_some() {
            self.choose(key);
            return;
        }
        if self.failed && action != Some(DiffChoose) {
            return;
        }
        if self.help && plain && keys.custom_review_keys() {
            let page = self.page.saturating_sub(2).max(1);
            let last = keys.review_rows().len().saturating_sub(1);
            let row = match key.code {
                KeyCode::Down => Some(self.help_row.saturating_add(1)),
                KeyCode::Up => Some(self.help_row.saturating_sub(1)),
                KeyCode::PageDown => Some(self.help_row.saturating_add(page)),
                KeyCode::PageUp => Some(self.help_row.saturating_sub(page)),
                KeyCode::Home => Some(0),
                KeyCode::End => Some(last),
                _ => None,
            };
            if let Some(row) = row {
                self.help_row = row.min(last);
                return;
            }
        }
        if press && (action == Some(DiffHelp) || plain && key.code == KeyCode::F(1)) {
            self.help = !self.help;
            self.help_row = 0;
            return;
        }
        if self.help || self.pending.is_some() || self.loading.is_some() {
            return;
        }
        let page = self.page.max(1);
        match action {
            Some(DiffDown | DiffUp) => self.scroll(action == Some(DiffDown), 1),
            Some(DiffPageDown | DiffPageUp) => self.scroll(action == Some(DiffPageDown), page),
            Some(DiffHalfDown | DiffHalfUp) => {
                self.scroll(action == Some(DiffHalfDown), (page / 2).max(1))
            }
            Some(DiffLast | DiffFirst) => self.scroll(action == Some(DiffLast), usize::MAX),
            Some(DiffNextFile | DiffPrevFile) => self.file(action == Some(DiffNextFile)),
            Some(DiffNextHunk | DiffPrevHunk) => self.hunk(action == Some(DiffNextHunk)),
            Some(DiffWrap) if press => self.toggle_wrap(),
            Some(DiffFull) if press && self.chat.area.is_some() => {
                self.chat.enabled = !self.chat.enabled;
                self.invalidate_files();
            }
            Some(DiffMark) if press && self.page != 0 => {
                if let Some(file) = self.files.get_mut(self.selected).filter(|f| f.hidden == 0) {
                    file.reviewed = !file.reviewed;
                }
            }
            Some(DiffView) if press => {
                self.layout = match self.layout {
                    DiffLayout::Auto if self.side_by_side => DiffLayout::Unified,
                    DiffLayout::Split => DiffLayout::Unified,
                    _ => DiffLayout::Split,
                };
            }
            Some(DiffTree) if press => self.tree = !self.tree,
            Some(DiffSingle) if press => self.continuous = !self.continuous,
            Some(DiffChoose) if press => {
                self.choice = Some(self.source);
                self.choosing_turn = self.last_turn;
                self.visible_choice = None;
            }
            // Fixed keys are also protected from reassignment by the parser.
            None if key.modifiers == KeyModifiers::ALT
                && matches!(key.code, KeyCode::PageUp | KeyCode::PageDown) =>
            {
                self.chat.page(key.code == KeyCode::PageDown)
            }
            None if plain => match key.code {
                KeyCode::Char('g') if g => self.scroll(false, usize::MAX),
                KeyCode::Char('g') => self.first_g = true,
                KeyCode::Left if !self.wrap => {
                    self.anchor = 0;
                    self.offset = self.offset.saturating_sub(8);
                }
                KeyCode::Right if !self.wrap => {
                    let last = self.current().map(|file| file.longest).unwrap_or(0);
                    if self.offset + 8 < last {
                        self.anchor = 0;
                        self.offset += 8;
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
}

fn filtered_git_command(text: &str) -> Option<(ReviewSource, ReviewPath)> {
    let (_, args) = text.trim_start().split_once(char::is_whitespace)?;
    let (scope, args) = args.trim_start().split_once(char::is_whitespace)?;
    let source = if scope.eq_ignore_ascii_case("worktree") {
        ReviewSource::Uncommitted
    } else if scope.eq_ignore_ascii_case("branch") {
        ReviewSource::Branch
    } else if scope.eq_ignore_ascii_case("committed") {
        ReviewSource::Committed
    } else {
        return None;
    };
    let path = args.trim_start().strip_prefix("--path ")?;
    Some((source, ReviewPath::parse(path.trim_start())?))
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

    /// The default only applies to the full, directly typed verb. A palette
    /// action, pasted command or abbreviation still opens the session.
    pub(in crate::tui) fn preferred_diff(&mut self, key: KeyEvent) -> Option<Vec<Effect>> {
        let source = self.view.diff_source;
        if source == ReviewSource::Session
            || !(self.overlay.is_none() || self.command_selected(BuiltinCommand::Diff))
            || !self.composer.text().eq_ignore_ascii_case("/diff")
            || self.direct_command_id().is_none()
            || !self.native_diff("/diff")
        {
            return None;
        }
        if key.kind != KeyEventKind::Press || !key.modifiers.is_empty() {
            return Some(Vec::new());
        }
        self.overlay = Overlay::None;
        let effects = self.request_diff_source(true, source);
        if let Overlay::Diff(menu) = &mut self.overlay {
            menu.preferred = true;
        }
        Some(effects)
    }

    pub(in crate::tui) fn typed_diff(&mut self) -> Option<Vec<Effect>> {
        let text = self.composer.text();
        if !self.native_diff(&text) {
            return None;
        }
        // Treat the entire tail as one literal name, including spaces.
        // Never forward it as flags, a pattern or a Git pathspec.
        if let Some((source, path)) = filtered_git_command(&text) {
            let effects = self.request_diff_source(true, source);
            if let ([Effect::Diff(ticket)], Overlay::Diff(menu)) =
                (effects.as_slice(), &mut self.overlay)
            {
                if menu.pending == Some(*ticket) {
                    menu.path_filter = Some(path);
                }
            }
            return Some(effects);
        }
        let mut args = text.split_whitespace().skip(1);
        match (args.next(), args.next()) {
            (None, None) => Some(self.request_diff(true)),
            (Some(scope), None) if scope.eq_ignore_ascii_case("session") => {
                Some(self.request_diff(true))
            }
            (Some(scope), None) if scope.eq_ignore_ascii_case("turn") => {
                Some(self.request_diff_scope(true, ReviewSource::Session, true))
            }
            (Some(scope), None) if scope.eq_ignore_ascii_case("worktree") => {
                Some(self.request_diff_source(true, ReviewSource::Uncommitted))
            }
            (Some(scope), None) if scope.eq_ignore_ascii_case("branch") => {
                Some(self.request_diff_source(true, ReviewSource::Branch))
            }
            (Some(scope), None) if scope.eq_ignore_ascii_case("committed") => {
                Some(self.request_diff_source(true, ReviewSource::Committed))
            }
            _ => {
                self.push_notice(
                    NoticeKind::Warning,
                    "Use /diff, /diff session, /diff turn, /diff worktree, /diff branch or /diff committed. Git sources accept --path <file or folder>.",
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
        self.request_diff_scope(slash, source, false)
    }

    pub(in crate::tui) fn request_diff_scope(
        &mut self,
        slash: bool,
        source: ReviewSource,
        last_turn: bool,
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
            // Still in the composer. F7 is fixed only inside the diff viewer.
            let key = crate::tui::render::transcript_shortcut(self, Shortcut::Tools.id(), "F7", "");
            let guide = if key.is_empty() || self.overlay.is_completion() {
                "Use Ctrl+P and search for Tool details.".to_owned()
            } else {
                format!("Press {key} before reviewing changes.")
            };
            self.push_notice(
                NoticeKind::Info,
                format!("Tool details are hidden. {guide}"),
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
            draft: review::Intent::begin(self, source),
            owner: None,
            preview: None,
            image_press: None,
            source,
            path_filter: None,
            preferred: false,
            failed: false,
            automatic: None,
            working: None,
            last_turn,
            choosing_turn: last_turn,
            turn_start: Menu::latest_prompt(&self.transcript),
            loading: None,
            files: vec![],
            saved: false,
            omitted: 0,
            limited: false,
            selected: 0,
            cursor: 0,
            offset: 0,
            layout: self.view.diff_layout,
            tree: self.view.diff_tree,
            chat: Default::default(),
            prefer_chat: self.view.diff_chat,
            continuous: self.view.diff_continuous,
            wrap: self.view.review_wrap,
            flow: Default::default(),
            anchor: 0,
            filter: None,
            find: None,
            bases: None,
            base: None,
            painted: Default::default(),
            confirm: None,
            choice: None,
            visible_choice: None,
            side_by_side: false,
            page: 0,
            first_g: false,
            help: false,
            help_row: 0,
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
            && (menu.requested_source() == ReviewSource::Session || self.tab_idle())
            && self.prompt_available())
        .then_some(menu)
    }

    /// Selecting an existing source keeps its exact snapshot and marks.
    /// A different source always goes through the normal host authorization
    /// path with a fresh ticket. No file or review mark crosses that boundary.
    pub(in crate::tui) fn confirm_diff_source(&mut self) -> Vec<Effect> {
        let Some(menu) = self.displayed_diff() else {
            return Vec::new();
        };
        let Some(source) = menu.choice.filter(|s| Some(*s) == menu.visible_choice) else {
            return Vec::new();
        };
        self.suppress_repeat = true;
        let Overlay::Diff(menu) = &mut self.overlay else {
            return Vec::new();
        };
        if !menu.failed && source == menu.source && menu.last_turn == menu.choosing_turn {
            menu.choice = None;
            menu.visible_choice = None;
            return Vec::new();
        }
        let last = menu.choosing_turn;
        let base = match source {
            ReviewSource::Branch | ReviewSource::Committed => menu.base.clone(),
            _ => None,
        };
        self.change_diff_scope(source, base, last)
    }

    fn change_diff_source(
        &mut self,
        source: ReviewSource,
        base: Option<bases::Base>,
    ) -> Vec<Effect> {
        self.change_diff_scope(source, base, false)
    }

    /// A completed turn invalidates every mark, search and pointer hit
    /// from the old range. Never replace a permission or another picker.
    pub(in crate::tui) fn refresh_turn_ticket(&mut self) -> Option<Uuid> {
        let menu = self.displayed_diff()?;
        if !menu.last_turn
            || menu.bases.is_some()
            || menu.pending.is_some()
            || menu.loading.is_some()
            || !self.tab_idle()
        {
            return None;
        }
        let effects = self.change_diff_scope(ReviewSource::Session, None, true);
        match effects.as_slice() {
            [Effect::Diff(id)] => Some(*id),
            _ => None,
        }
    }

    fn change_diff_scope(
        &mut self,
        source: ReviewSource,
        base: Option<bases::Base>,
        last_turn: bool,
    ) -> Vec<Effect> {
        let Some(menu) = self.displayed_diff() else {
            return Vec::new();
        };
        let view = (menu.layout, menu.tree, menu.continuous, menu.wrap);
        // Keep the same restriction across Git sources and base changes.
        // Explicitly opening the transcript ends a Git comparison.
        let path_filter = if source == ReviewSource::Session {
            None
        } else {
            menu.path_filter.clone()
        };
        let chat = menu.chat;
        if !self.tab_idle() || !self.native_diff("/diff") {
            return Vec::new();
        }
        self.close_overlay();
        let effects = self.request_diff_scope(false, source, last_turn);
        if let Overlay::Diff(menu) = &mut self.overlay {
            (menu.layout, menu.tree, menu.continuous, menu.wrap) = view;
            menu.chat = chat;
            menu.chat.invalidate();
            menu.base = base;
            menu.path_filter = path_filter;
        }
        effects
    }

    pub(in crate::tui) fn handle_diff_key(&mut self, key: KeyEvent) {
        let plain = key.modifiers.is_empty();
        let hide = plain && key.code == KeyCode::F(7);
        let active = self.displayed_diff().is_some_and(|menu| {
            menu.filter.is_none()
                && menu.find.is_none()
                && menu.bases.is_none()
                && menu.confirm.is_none()
                && menu.choice.is_none()
                && menu.review_confirmation().is_none()
        });
        let shortcut = active.then(|| self.keymap.review_key(key)).flatten();
        let interrupt =
            key.modifiers == KeyModifiers::CONTROL && matches!(key.code, KeyCode::Char('c' | 'C'));
        let close = interrupt
            || shortcut == Some(Shortcut::DiffClose)
            || plain && (key.code == KeyCode::Esc || !active && key.code == KeyCode::Char('q'));
        self.suppress_repeat = hide || close;
        if (close || hide) && key.kind != KeyEventKind::Press {
            return;
        }
        if !hide && (!close || plain) && self.displayed_diff().is_some() {
            if let Overlay::Diff(menu) = &mut self.overlay {
                if menu.file_key(key) {
                    return;
                }
            }
        }
        if close
            && plain
            && self
                .displayed_diff()
                .is_some_and(|menu| menu.choice.is_some())
        {
            if let Overlay::Diff(menu) = &mut self.overlay {
                menu.choice = None;
                menu.visible_choice = None;
            }
        } else if close && !interrupt && self.displayed_diff().is_some_and(|menu| menu.help) {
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
            menu.key(key, shortcut, &self.keymap);
        }
    }
}
