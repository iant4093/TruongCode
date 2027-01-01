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
    completions::{filter_mentions, FileMatch, MAX_COMPLETION_ITEMS},
    excerpt::{parse, valid_relative},
    state::{AppState, Effect, Overlay},
};

mod location;
pub(super) use location::Position;
mod recent;
pub(super) use recent::Pick;
mod workers;

pub(super) const MAX_QUERY: usize = 2048;

pub(super) fn valid_query(query: &str) -> bool {
    query.is_empty()
        || (query.len() <= MAX_QUERY && valid_relative(query.strip_suffix('/').unwrap_or(query)))
}

// A colon is never valid in the actual indexed filename. Accept it
// only as part of a complete, validated source position in the picker.
fn valid_mention(query: &str) -> bool {
    valid_query(query)
        || (query.len() <= MAX_QUERY
            && query.contains(':')
            && matches!(parse(query).1, Some(Ok(_))))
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

    /// A trailing slash is reserved for real directory entries. Keep
    /// editor selections and line reads on the stricter file-only path.
    pub(super) fn entry(&self, path: &str) -> bool {
        match path.strip_suffix('/') {
            Some(folder) => valid_query(path) && self.permitted(folder, true),
            None => self.file(path),
        }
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
pub(super) fn rank(files: &[String], query: &str, folder: Option<&str>) -> Vec<FileMatch> {
    rank_picker(files, query, folder, false)
}

pub(super) fn rank_picker(
    files: &[String],
    query: &str,
    folder: Option<&str>,
    folders_only: bool,
) -> Vec<FileMatch> {
    if !valid_mention(query) || (folders_only && !valid_query(query)) {
        return Vec::new();
    }
    let (base, ranged) = mention_query(query);
    let lookup = if ranged && !files.iter().any(|path| path == query) {
        base
    } else {
        query
    };
    let mut matches = filter_mentions(files, lookup, MAX_COMPLETION_ITEMS, ranged, folder);
    // An explicit folder operand may select the named parent even while
    // browsing its children. Never synthesize a row from an unverified query.
    if (folders_only || matches.is_empty())
        && query.ends_with('/')
        && files.iter().any(|p| p == query)
    {
        matches.insert(
            0,
            FileMatch {
                path: query.to_owned(),
                score: i64::MAX,
                indices: (0..query.chars().count()).collect(),
            },
        );
        matches.truncate(MAX_COMPLETION_ITEMS);
    }
    if ranged {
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

pub(super) fn mention_query(query: &str) -> (&str, bool) {
    // A hash in a directory name is literal. Only the final segment
    // can carry a request to review file lines.
    if !query.contains(':')
        && query
            .rsplit_once('#')
            .is_some_and(|(_, suffix)| suffix.contains('/'))
    {
        return (query, false);
    }
    let (base, lines) = parse(query);
    (base, lines.is_some())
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

/// Geometry of the path preview from the last unobscured frame.
/// No names or terminal coordinates survive in the picker.
#[derive(Clone, Copy)]
pub(super) struct PathPage {
    pub(super) index: usize,
    pub(super) count: usize,
}

#[derive(Default)]
pub(super) struct Menu {
    pub(super) guarded: bool,
    /// True only for built-in /cd arguments, never explicit @ mentions.
    pub(super) directory: bool,
    pub(super) forgot_recent: bool,
    pub(super) location: Option<(Target, zeroize::Zeroizing<String>)>,
    pub(super) status: Status,
    pub(super) navigated: bool,
    pub(super) needs_frame: bool,
    pub(super) preview: Option<PathPage>,
    generation: u64,
    /// Set only for the immediate keyboard edit of an unclaimed lookup.
    /// A pick, cursor move, owner reset or programmatic refresh disarms it.
    range_edit: bool,
    /// The exact lookup behind a verified row. A pending line edit can
    /// retain that one row, never the rest of a previous search.
    pub(super) row_owner: Option<Box<Target>>,
    pick: Option<(Uuid, Target, usize, String, Pick)>,
    recents: recent::Recents,
    pub(super) workers: workers::Rows,
    pub(super) folder: Option<(usize, String)>,
}

impl fmt::Debug for Menu {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileMenu").finish_non_exhaustive()
    }
}

impl Menu {
    /// Cached rows are only navigation seeds until the current search
    /// returns. Do not paint stale names or their file/folder affordances.
    pub(super) fn awaiting_scan(&self) -> bool {
        self.guarded && !self.directory && !matches!(self.status, Status::Ready | Status::Partial)
    }

    pub(super) fn page_path(&mut self, down: bool) -> bool {
        let Some(page) = self.preview.as_mut().filter(|page| page.count > 1) else {
            return false;
        };
        let index = if down {
            (page.index + 1).min(page.count - 1)
        } else {
            page.index.saturating_sub(1)
        };
        if index != page.index {
            page.index = index;
            self.clear_recent_view();
            self.pick = None;
            self.needs_frame = self.guarded;
        }
        true
    }

    pub(super) fn invalidate_view(&mut self) {
        self.workers.invalidate();
        self.clear_recent_view();
        self.preview = None;
        self.pick = None;
        self.needs_frame = self.guarded;
    }

    pub(super) fn navigate(&mut self, has_matches: bool) {
        self.workers.invalidate();
        self.clear_recent_view();
        // A different selection may replace a wrapped path or move the
        // window of visible names. Do not accept the old presentation.
        if self.preview.is_some() || !self.workers.names().is_empty() {
            self.invalidate_view();
        }
        self.pick = None;
        if self.awaiting_scan() {
            // Arrow input on hidden seeds cannot authorize a range review.
            self.row_owner = None;
        }
        self.navigated = has_matches;
        self.forgot_recent = false;
    }

    pub(super) fn reset(&mut self) {
        self.workers = Default::default();
        self.row_owner = None;
        self.generation = self.generation.wrapping_add(1);
        self.range_edit = false;
        self.recents = Default::default();
        self.pick = None;
        self.folder = None;
        self.directory = false;
        self.location = None;
        self.forgot_recent = false;
        self.status = Status::Idle;
        self.navigated = false;
        self.preview = None;
        self.needs_frame = false;
    }

    pub(super) fn consume(&mut self, id: Uuid) -> Option<(Target, usize, String, Pick)> {
        if self
            .pick
            .as_ref()
            .is_none_or(|(pending, ..)| *pending != id)
        {
            return None;
        }
        let (_, target, selection, path, pick) = self.pick.take()?;
        Some((target, selection, path, pick))
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Target {
    pub(super) context: Option<Uuid>,
    pub(super) folders_only: bool,
    pub(super) session: Uuid,
    pub(super) directory: bool,
    pub(super) query: String,
    pub(super) folder: Option<String>,
    pub(super) start: usize,
    workspace: PathBuf,
    agent: Option<String>,
    mode: AgentMode,
    model: String,
    cursor: usize,
    generation: u64,
}

impl Target {
    /// Both searches walk exactly the same folder. Only the final ranking
    /// (including collisions with literal # filenames) can depend on a range.
    pub(super) fn continues_walk(&self, previous: &Self, menu: &Menu) -> bool {
        if !menu.range_edit || self.directory || previous.directory || self.query == previous.query
        {
            return false;
        }
        let (before, old_range) = mention_query(&previous.query);
        let (after, new_range) = mention_query(&self.query);
        if before.is_empty()
            || before != after
            || before.ends_with('/')
            || !(old_range || new_range)
        {
            return false;
        }
        let mut next = previous.clone();
        next.cursor = self.cursor;
        next.query.clone_from(&self.query);
        next.generation = next.generation.wrapping_add(1);
        &next == self
    }
}

impl AppState {
    pub(super) fn directory_query(&self) -> Option<(usize, String)> {
        let chars = self.composer.chars();
        if !self.file_menu.guarded
            || !self.tab_idle()
            || self.worker_parent.is_some()
            || self.has_files()
            || self.composer.rejected_setup
            || self.composer.selection().is_some()
            || chars.len() < 4
            || chars.len() > MAX_QUERY + 4
            || chars.first() != Some(&'/')
            || chars.get(3) != Some(&' ')
            || !chars[1].eq_ignore_ascii_case(&'c')
            || !chars[2].eq_ignore_ascii_case(&'d')
            || !self
                .commands
                .iter()
                .any(|cmd| cmd.is_builtin() && cmd.name == "cd")
        {
            return None;
        }
        let start = chars[4..].iter().take_while(|ch| **ch == ' ').count() + 4;
        let cursor = self.composer.cursor();
        if cursor != chars.len()
            && !(cursor + 1 == chars.len()
                && cursor > start
                && matches!(chars[start], '\'' | '"')
                && chars.get(cursor) == chars.get(start))
        {
            return None;
        }
        let query: String = chars.get(start..cursor)?.iter().collect();
        if query.len() > MAX_QUERY
            || query.chars().any(char::is_control)
            || query.starts_with('@')
            || query == "--reset"
            || query.starts_with('~')
            || query.chars().next().is_some_and(|ch| {
                matches!(ch, '\'' | '"') && query.len() > 1 && query.ends_with(ch)
            })
        {
            return None;
        }
        Some((start, query))
    }

    pub(super) fn path_pointer_origin(&self, start: usize) -> bool {
        if !self.composer.path_pointer_origin(start) {
            return false;
        }
        let chars = self.composer.chars();
        if chars.first() != Some(&'/') {
            return true;
        }
        let verb: String = chars
            .iter()
            .copied()
            .take_while(|ch| !ch.is_whitespace())
            .take("/reference".len() + 1)
            .collect();
        !(verb.eq_ignore_ascii_case("/cd") || super::excerpt::command(&verb))
            || self.path_command_id().is_some()
    }

    /// Bind a row gesture to the exact published scan, never to a cached
    /// seed, hidden result or pending authorization. Retain no path text.
    pub(super) fn pointer_file_stamp(&self) -> Option<u64> {
        use std::hash::{DefaultHasher, Hash, Hasher};

        let menu = &self.file_menu;
        if !menu.guarded
            || menu.needs_frame
            || menu.pick.is_some()
            || !matches!(menu.status, Status::Ready | Status::Partial)
            || self.composer.chars().len() > super::excerpt::DRAFT_LIMIT
        {
            return None;
        }
        let target = self.file_target()?;
        let current = if target.directory {
            menu.location.as_ref().map(|(owner, _)| owner)
        } else {
            menu.row_owner.as_deref()
        };
        if current != Some(&target)
            || !self.path_pointer_origin(target.start)
            || (!target.directory
                && self
                    .composer
                    .chars()
                    .get(target.cursor)
                    .is_some_and(|c| !c.is_whitespace()))
        {
            return None;
        }
        let mut stamp = DefaultHasher::new();
        menu.generation.hash(&mut stamp);
        std::mem::discriminant(&menu.status).hash(&mut stamp);
        self.path_command_id().hash(&mut stamp);
        target.directory.hash(&mut stamp);
        target.start.hash(&mut stamp);
        target.cursor.hash(&mut stamp);
        target.folder.hash(&mut stamp);
        menu.workers.names().hash(&mut stamp);
        self.pending_files.batch_id().hash(&mut stamp);
        self.composer.chars().hash(&mut stamp);
        Some(stamp.finish())
    }

    pub(super) fn file_target(&self) -> Option<Target> {
        let Overlay::Files {
            token_start, query, ..
        } = &self.overlay
        else {
            return None;
        };
        let directory = self.file_menu.directory;
        if !self.prompt_available()
            || self.worker_parent.is_some()
            || !directory && !valid_mention(query)
        {
            return None;
        }
        let cursor = self.composer.cursor();
        if directory {
            let (start, current) = self.directory_query()?;
            if start != *token_start || &current != query {
                return None;
            }
        } else {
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
        }
        Some(Target {
            folders_only: self.context_folders(),
            context: if self.context_file_menu() {
                self.direct_command_id()
            } else {
                None
            },
            session: self.session_id?,
            directory,
            query: query.clone(),
            folder: self
                .file_menu
                .folder
                .as_ref()
                .filter(|(start, path)| *start == *token_start && query.starts_with(path))
                .map(|(_, path)| path.clone()),
            start: *token_start,
            workspace: self.workspace_root.clone(),
            agent: self.active_agent.clone(),
            mode: self.mode,
            model: self.displayed_model().to_owned(),
            cursor,
            generation: self.file_menu.generation,
        })
    }

    /// Called only after typing or erasing characters in the composer.
    /// Keep a verified choice through changes to the line suffix alone.
    /// Pending picks always expire. The host may reuse a still-running walk
    /// if it can install the final query before any ranking starts.
    pub(super) fn refresh_after_file_edit(&mut self) {
        let may_continue = self.file_menu.guarded
            && !self.file_menu.directory
            && self.file_menu.status == Status::Searching
            && self.file_menu.pick.is_none();
        let previous = match &self.overlay {
            Overlay::Files {
                query,
                matches,
                selected,
                token_start,
            } if self.file_menu.guarded
                && !self.file_menu.directory
                && (self.file_menu.row_owner.is_some() || self.file_menu.navigated) =>
            {
                Some((*token_start, query.clone(), matches.get(*selected).cloned()))
            }
            _ => None,
        };
        let verified = self.file_menu.row_owner.take();
        let unseen = self.file_menu.needs_frame;
        self.refresh_completion_overlay();
        self.file_menu.range_edit = may_continue;
        let Some((start, query, row)) = previous else {
            return;
        };
        let Some(target) = self.file_target() else {
            return;
        };
        let (before, old_range) = mention_query(&query);
        let (after, new_range) = mention_query(&target.query);
        if target.directory
            || target.start != start
            || before != after
            || !(old_range || new_range)
            || target.query == query
        {
            return;
        }
        let Overlay::Files { matches, .. } = &mut self.overlay else {
            return;
        };
        // An exact literal hash-suffixed filename has its own meaning.
        if new_range && matches.iter().any(|entry| entry.path == target.query) {
            return;
        }
        matches.clear();
        self.file_menu.navigated = true;
        let Some(row) = row else { return };
        if row.path.ends_with('/') || old_range && row.path == query {
            return;
        }
        if let Some(mut row_owner) = verified {
            if row_owner.query != query {
                return;
            }
            row_owner.cursor = target.cursor;
            row_owner.query.clone_from(&target.query);
            row_owner.generation = row_owner.generation.wrapping_add(1);
            if *row_owner != target {
                return;
            }
            if !unseen {
                self.file_menu.row_owner = Some(row_owner);
            }
        }
        // A cancelled review or a selection made before the last frame
        // remains a hidden seed until the new walk sees the name again.
        matches.push(row);
    }

    pub(super) fn expand_folder(&mut self) -> Option<Vec<Effect>> {
        let Overlay::Files {
            query,
            selected,
            token_start,
            matches,
        } = &self.overlay
        else {
            return None;
        };
        let path = &matches.get(*selected)?.path;
        if !path.ends_with('/') {
            return None;
        }
        let (query, index, start, path) = (query.clone(), *selected, *token_start, path.clone());
        Some(self.select_workspace_file(&query, index, start, &path, true))
    }

    pub(super) fn select_workspace_file(
        &mut self,
        query: &str,
        selected: usize,
        start: usize,
        path: &str,
        expand: bool,
    ) -> Vec<Effect> {
        self.suppress_repeat = true;
        if !self.file_menu.directory
            && path.ends_with('/')
            && (mention_query(query).1 || expand && query == path)
        {
            return Vec::new();
        }
        if !self.file_menu.guarded {
            self.apply_workspace_entry(query, selected, start, path, expand);
            return Vec::new();
        }
        let Some(target) = self.file_target() else {
            return Vec::new();
        };
        if self.file_menu.needs_frame
            || !target.directory
                && self
                    .composer
                    .chars()
                    .get(target.cursor)
                    .is_some_and(|ch| !ch.is_whitespace())
        {
            return Vec::new();
        }
        if self.context_file_menu() && !self.context_candidate(&target, path, expand) {
            self.push_notice(super::state::NoticeKind::Warning,
                "Choose a matching file or folder after typing /context file or /context dir. Tab browses folders.");
            return Vec::new();
        }
        let id = Uuid::new_v4();
        self.file_menu.pick = Some((id, target, selected, path.to_owned(), Pick::Fill { expand }));
        vec![Effect::ChooseWorkspaceFile(id)]
    }

    pub(super) fn apply_workspace_entry(
        &mut self,
        query: &str,
        selected: usize,
        start: usize,
        path: &str,
        expand: bool,
    ) {
        if expand {
            if !path.ends_with('/') || !valid_query(path) || mention_query(query).1 {
                return;
            }
            let end = self.composer.cursor();
            self.composer.replace_token(start, end, &format!("@{path}"));
            self.file_menu.folder = Some((start, path.to_owned()));
            self.refresh_completion_overlay();
            self.file_menu.needs_frame = self.file_menu.guarded;
        } else {
            self.insert_workspace_file(query, selected, start, path);
        }
    }

    pub(super) fn insert_workspace_file(
        &mut self,
        query: &str,
        selected: usize,
        start: usize,
        path: &str,
    ) {
        if query != path && mention_query(query).1 {
            if let Some(lines) = parse(query).1 {
                self.review_excerpt(lines, path, start, selected);
                return;
            }
        }
        let replacement = format!("{path} ");
        let end = self.composer.cursor().min(self.composer.chars().len());
        if let Err(warning) = self.composer.check_file_mark(path, start.min(end)..end) {
            self.push_notice(super::state::NoticeKind::Warning, warning);
            return;
        }
        // A deliberate @ selection may supply the entire directory.
        // Never treat a surrounding argument, quote or suffix as selected.
        let chars = self.composer.chars();
        let whole_directory = matches!(chars, ['/', 'c' | 'C', 'd' | 'D', ' ', ..])
            && start >= 4
            && start <= end
            && end == chars.len()
            && chars[3..start].iter().all(|&c| c == ' ')
            && path != "--reset"
            && path.trim() == path
            && !path.starts_with(['\'', '"']);
        self.composer
            .replace_token(start.min(end), end, &replacement);
        if valid_relative(path.strip_suffix('/').unwrap_or(path)) {
            self.note_workspace_path(start.min(end), path);
            if whole_directory {
                self.mark_directory_command(true);
            }
        }
        self.overlay = Overlay::None;
        self.file_menu.reset();
    }
}
