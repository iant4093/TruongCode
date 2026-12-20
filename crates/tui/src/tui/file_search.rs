//! Workspace-file completions are metadata only. They never request a
//! permission, read file bodies or store an unsubmitted draft.
use std::{
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
};

use opencode_core::{agent::AgentRunner, AgentMode, PermissionAction, ToolContext};
use opencode_tools::path_guard::{guard_workspace_path, DenyFilter};
use uuid::Uuid;

use super::{
    completions::{filter_files, FileMatch, MAX_COMPLETION_ITEMS},
    excerpt::{parse, valid_relative},
    state::{AppState, Effect, Overlay},
};

pub(super) const MAX_QUERY: usize = 2048;

pub(super) fn valid_query(query: &str) -> bool {
    query.is_empty()
        || (query.len() <= MAX_QUERY && valid_relative(query.strip_suffix('/').unwrap_or(query)))
}

/// Search and line review both resolve relative names from the same root.
/// The chat's current directory may point at a different subtree after /cd.
pub(super) fn workspace_context(runner: &AgentRunner, call_id: String) -> ToolContext {
    let config = runner.config();
    ToolContext {
        session_id: config.session_id,
        message_id: Uuid::new_v4(),
        call_id,
        workspace_root: config.workspace_root.clone(),
        working_dir: config.workspace_root.clone(),
        agent_mode: runner.mode(),
        cancel: config.cancel.child_token(),
        file_tracker: config.file_tracker.clone(),
        snapshots: config.snapshots.clone(),
        lsp_client: None,
        permission_requester: config.permission_requester.clone(),
        events: config.events.clone(),
    }
}

#[derive(Clone)]
pub(super) struct Access {
    pub(super) ctx: Arc<ToolContext>,
    denied: DenyFilter,
}

impl Access {
    pub(super) fn new(runner: &AgentRunner) -> Option<Self> {
        let mut ctx = workspace_context(runner, "file-completion".into());
        // Cancelling a chat turn does not cancel a new draft's index.
        ctx.cancel = Default::default();
        let denied = DenyFilter::new(&ctx, PermissionAction::Glob).ok()?;
        Some(Self {
            ctx: Arc::new(ctx),
            denied,
        })
    }

    pub(super) fn cancelled(&self) -> bool {
        self.ctx.cancel.is_cancelled()
    }

    pub(super) fn directory(&self, path: &Path) -> bool {
        let Ok(relative) = path.strip_prefix(&self.ctx.workspace_root) else {
            return false;
        };
        if relative.as_os_str().is_empty() {
            return self.permitted(".", true);
        }
        let Some(raw) = relative.to_str() else {
            return false;
        };
        #[cfg(unix)]
        if raw.contains('\\') {
            return false;
        }
        self.permitted(&raw.replace('\\', "/"), true)
    }

    pub(super) fn file(&self, path: &str) -> bool {
        self.permitted(path, false)
    }

    fn permitted(&self, path: &str, directory: bool) -> bool {
        if self.cancelled() || !(valid_relative(path) || directory && path == ".") {
            return false;
        }
        let Ok(guarded) = guard_workspace_path(&self.ctx, path) else {
            return false;
        };
        if self.denied.blocked(&guarded)
            || guarded.logical != self.ctx.workspace_root.join(path)
            || crate::runtime::strip_verbatim_prefix(guarded.canonical) != guarded.logical
        {
            return false;
        }
        let Ok(meta) = guarded.logical.symlink_metadata() else {
            return false;
        };
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return false;
            }
        }
        if directory {
            meta.is_dir()
        } else {
            meta.is_file()
        }
    }
}

/// Keep literal hash-suffixed filenames addressable while stripping line
/// suffixes from searches. An exact name must precede fuzzy alternatives.
pub(super) fn rank(files: &[String], query: &str) -> Vec<FileMatch> {
    if !valid_query(query) {
        return Vec::new();
    }
    let (base, lines) = parse(query);
    let lookup = if lines.is_some() && !files.iter().any(|path| path == query) {
        base
    } else {
        query
    };
    let mut matches = filter_files(files, lookup, MAX_COMPLETION_ITEMS);
    if lines.is_some() {
        matches.retain(|row| valid_relative(&row.path));
        if valid_relative(lookup) && files.iter().any(|path| path == lookup) {
            matches.retain(|row| row.path != lookup);
            matches.insert(
                0,
                FileMatch {
                    path: lookup.to_owned(),
                    score: i64::MAX,
                    indices: (0..lookup.chars().count()).collect(),
                },
            );
            matches.truncate(MAX_COMPLETION_ITEMS);
        }
    }
    matches
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Status {
    #[default]
    Idle,
    Searching,
    Ready,
    Partial,
    Unavailable,
}

#[derive(Default)]
pub(super) struct Menu {
    pub(super) guarded: bool,
    pub(super) status: Status,
    pub(super) navigated: bool,
    pub(super) needs_frame: bool,
    generation: u64,
    pick: Option<(Uuid, Target, usize, String)>,
}

impl fmt::Debug for Menu {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileMenu").finish_non_exhaustive()
    }
}

impl Menu {
    pub(super) fn navigate(&mut self, has_matches: bool) {
        self.pick = None;
        self.navigated = has_matches;
    }

    pub(super) fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.pick = None;
        self.status = Status::Idle;
        self.navigated = false;
        self.needs_frame = false;
    }

    pub(super) fn consume(&mut self, id: Uuid) -> Option<(Target, usize, String)> {
        if self
            .pick
            .as_ref()
            .is_none_or(|(pending, ..)| *pending != id)
        {
            return None;
        }
        let (_, target, selection, path) = self.pick.take()?;
        Some((target, selection, path))
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Target {
    pub(super) session: Uuid,
    pub(super) query: String,
    pub(super) start: usize,
    workspace: PathBuf,
    agent: Option<String>,
    mode: AgentMode,
    model: String,
    cursor: usize,
    generation: u64,
}

impl AppState {
    pub(super) fn file_target(&self) -> Option<Target> {
        let Overlay::Files {
            token_start, query, ..
        } = &self.overlay
        else {
            return None;
        };
        if !self.prompt_available() || self.worker_parent.is_some() || !valid_query(query) {
            return None;
        }
        let cursor = self.composer.cursor();
        let chars = self.composer.chars();
        if chars.get(*token_start) != Some(&'@')
            || (*token_start > 0 && !chars[*token_start - 1].is_whitespace())
            || cursor.saturating_sub(*token_start) > MAX_QUERY + 1
        {
            return None;
        }
        let actual: String = chars.get(token_start + 1..cursor)?.iter().collect();
        #[cfg(windows)]
        let actual = actual.replace('\\', "/");
        if *query != actual {
            return None;
        }
        Some(Target {
            session: self.session_id?,
            query: query.clone(),
            start: *token_start,
            workspace: self.workspace_root.clone(),
            agent: self.active_agent.clone(),
            mode: self.mode,
            model: self.displayed_model().to_owned(),
            cursor,
            generation: self.file_menu.generation,
        })
    }

    pub(super) fn select_workspace_file(
        &mut self,
        query: &str,
        selected: usize,
        start: usize,
        path: &str,
    ) -> Vec<Effect> {
        self.suppress_repeat = true;
        if !self.file_menu.guarded {
            self.insert_workspace_file(query, selected, start, path);
            return Vec::new();
        }
        let Some(target) = self.file_target() else {
            return Vec::new();
        };
        if self.file_menu.needs_frame
            || self
                .composer
                .chars()
                .get(target.cursor)
                .is_some_and(|ch| !ch.is_whitespace())
        {
            return Vec::new();
        }
        let id = Uuid::new_v4();
        self.file_menu.pick = Some((id, target, selected, path.to_owned()));
        vec![Effect::ChooseWorkspaceFile(id)]
    }

    pub(super) fn insert_workspace_file(
        &mut self,
        query: &str,
        selected: usize,
        start: usize,
        path: &str,
    ) {
        if query != path {
            if let Some(lines) = parse(query).1 {
                self.review_excerpt(lines, path, start, selected);
                return;
            }
        }
        let replacement = format!("{path} ");
        let end = self.composer.cursor().min(self.composer.chars().len());
        self.composer
            .replace_token(start.min(end), end, &replacement);
        if super::excerpt::valid_relative(path) {
            self.composer.note_file(start.min(end), path, false);
        }
        self.overlay = Overlay::None;
        self.file_menu.reset();
    }
}
