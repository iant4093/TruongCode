//! Navigation is local to the displayed transcript. Never reload hidden mini
//! history, inspect prompt drafts, or forward search text to a provider.
use super::{
    sessions::validate_session_title,
    state::{
        AppState, Effect, NoticeKind, Overlay, RelativeSession, TabAction, TranscriptEntry,
        UserShell,
    },
};

use opencode_integrations::config::{ConfigScope, SkillDefinition};
use opencode_integrations::mcp::McpSkillSource;
use std::hash::{BuildHasher, RandomState};
use uuid::Uuid;

// The effect carries only a one-shot id. Neither pasted commands nor a
// delayed action from another chat can become a direct title write.
pub(super) struct RenameRequest {
    ticket: Uuid,
    source: super::tabs::Row,
    draft: super::state::stash::Stamp,
    command: Option<Uuid>,
    target: RenameTarget,
}

pub(super) enum RenameTarget {
    Palette,
    Editor,
    Review(String),
    Apply(String),
}

impl std::fmt::Debug for RenameRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenameRequest").finish_non_exhaustive()
    }
}

impl AppState {
    fn rename_target(&self, slash: bool) -> Result<RenameTarget, &'static str> {
        if !slash {
            return Ok(RenameTarget::Palette);
        }
        if self.has_files() {
            return Err("Attachments kept. Choose Rename this chat from Ctrl+P.");
        }
        let text = self.composer.text();
        if text
            .chars()
            .any(|c| c.is_control() || super::fork_picker::unsafe_character(c))
        {
            return Err("Use a single line for the title.");
        }
        let (name, args) = text.split_once(char::is_whitespace).unwrap_or((&text, ""));
        let direct = self.direct_command_id().is_some()
            && !self.composer.has_recall_draft()
            && self.composer.cursor() == self.composer.chars().len()
            && self.composer.selection().is_none();
        if !name.eq_ignore_ascii_case("/rename") {
            // A highlighted completion can open the editor, never write
            // the unrelated filter that selected it.
            return Ok(RenameTarget::Palette);
        }
        if args.trim().is_empty() {
            return Ok(if direct {
                RenameTarget::Editor
            } else {
                RenameTarget::Palette
            });
        }
        let title = validate_session_title(args).map_err(|error| error.message())?;
        if direct {
            Ok(RenameTarget::Apply(title))
        } else {
            Ok(RenameTarget::Review(title))
        }
    }

    pub(super) fn request_active_rename(&mut self, slash: bool) -> Vec<Effect> {
        self.suppress_repeat = true;
        self.rename_request = None;
        if self.worker_parent.is_some() {
            self.worker_notice();
            return Vec::new();
        }
        let Some(source) = super::tabs::Row::active(self).filter(|_| !self.overlay.is_modal())
        else {
            self.push_notice(NoticeKind::Warning, "Rename requires an idle primary chat.");
            return Vec::new();
        };
        let target = match self.rename_target(slash) {
            Ok(target) => target,
            Err(message) => {
                self.push_notice(NoticeKind::Warning, message);
                return Vec::new();
            }
        };
        let ticket = Uuid::new_v4();
        self.overlay = Overlay::None;
        self.rename_request = Some(Box::new(RenameRequest {
            ticket,
            source,
            draft: self.stash_stamp(),
            command: self.direct_command_id(),
            target,
        }));
        vec![Effect::Tab {
            session: source.id,
            action: TabAction::RenameActive(ticket),
        }]
    }

    pub(super) fn take_active_rename(&mut self, ticket: Uuid) -> Option<RenameTarget> {
        let request = self.rename_request.take()?;
        (ticket == request.ticket
            && self.overlay.is_none()
            && super::tabs::Row::active(self) == Some(request.source)
            && self.stash_stamp() == request.draft
            && self.direct_command_id() == request.command
            && self
                .commands
                .iter()
                .any(|row| row.name == "rename" && row.is_builtin()))
        .then_some(request.target)
    }
}

/// The public overlay contains labels only. Keep a private, short-lived
/// fingerprint for each eligible definition so a body-only edit, origin
/// change or newly shadowed skill cannot silently replace a selection.
pub(super) struct SkillMenu {
    pub(super) ticket: Uuid,
    pub(super) pointer: super::app::skill_pointer::Pointer,
    pub(super) focused: bool,
    // Including the marker, ID and gap. Keep detail space stable when
    // moving between filtered results without measuring every row on paint.
    pub(super) widest: usize,
    pub(super) remote_width: u16,
    keys: RandomState,
    owner: u64,
    rows: Vec<u64>,
    pub(super) remote: Option<RemoteSkills>,
    completion: Option<SkillCompletion>,
}

/// The picker holds only checked, listed aliases and opaque generations.
/// It cannot retrieve a manifest or issue a resource request.
#[derive(PartialEq, Eq)]
pub(super) struct RemoteSkills {
    pub(super) sources: Vec<McpSkillSource>,
    entries: Vec<(String, String)>,
}

fn qualified_id(id: &str) -> Option<&str> {
    let (server, name) = id.split_once(':')?;
    (id.len() <= 192
        && !name.is_empty()
        && !name.ends_with('.')
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._~-".contains(&c))
        && opencode_storage::repository::mcp_skill_header(server).is_some())
    .then_some(server)
}

impl RemoteSkills {
    pub(super) fn checked(
        sources: Vec<McpSkillSource>,
        mut entries: Vec<(String, String)>,
    ) -> Option<Self> {
        let servers: std::collections::BTreeSet<_> =
            sources.iter().map(McpSkillSource::server).collect();
        entries.retain(|(id, server)| {
            qualified_id(id) == Some(server.as_str()) && servers.contains(server.as_str())
        });
        entries.sort_unstable();
        if entries.is_empty() || entries.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return None;
        }
        Some(Self { sources, entries })
    }
}

// Captured only on the explicit switch from file suggestions. Never
// replace another token when editing a filter or moving between chats.
struct SkillCompletion {
    start: usize,
    end: usize,
    filter: String,
    punctuation: String,
}

impl SkillCompletion {
    fn current(state: &AppState) -> Option<Self> {
        let Overlay::Files {
            token_start, query, ..
        } = &state.overlay
        else {
            return None;
        };
        let start = *token_start;
        let end = state.composer.cursor();
        let chars = state.composer.chars();
        if state.file_menu.directory
            || query.len()
                > if query.contains(':') {
                    QUERY_LIMIT
                } else {
                    128
                }
            || !state.composer.skill_completion_available(start..end)
            || chars.get(start) != Some(&'@')
            || (start > 0 && !chars[start - 1].is_whitespace())
            || chars.get(end).is_some_and(|ch| !ch.is_whitespace())
            || !chars.get(start + 1..end)?.iter().copied().eq(query.chars())
        {
            return None;
        }
        let prefix = opencode_tools::skill::mention_stem(query);
        if qualified_id(prefix).is_none()
            && (prefix.len() > 64
                || (!query.is_empty()
                    && !prefix
                        .as_bytes()
                        .first()
                        .is_some_and(u8::is_ascii_alphanumeric))
                || !prefix
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'_' | b'.')))
        {
            return None;
        }
        Some(Self {
            start,
            end,
            filter: prefix.to_owned(),
            punctuation: query[prefix.len()..].to_owned(),
        })
    }
}

impl std::fmt::Debug for SkillMenu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SkillMenu").finish_non_exhaustive()
    }
}

impl SkillMenu {
    /// The shortcut changes pickers, never selects a file. A pending search
    /// need not have results. If rows were published, they must still belong
    /// to this exact draft and chat. A server-qualified ID can contain ':'
    /// and therefore intentionally has no filesystem target.
    pub(super) fn can_complete(state: &AppState) -> bool {
        state.session_id.is_some()
            && !state.directory_blurred
            && state.selected_attachment().is_none()
            && state.composer.chars().len() <= super::excerpt::DRAFT_LIMIT
            && SkillCompletion::current(state)
                .is_some_and(|token| state.composer.path_pointer_origin(token.start))
            && state
                .file_menu
                .row_owner
                .as_deref()
                .is_none_or(|owner| state.file_target().as_ref() == Some(owner))
    }

    pub(super) fn new(state: &AppState) -> Self {
        let keys = RandomState::new();
        Self {
            ticket: Uuid::new_v4(),
            pointer: Default::default(),
            focused: true,
            widest: 0,
            remote_width: 0,
            owner: Self::owner(&keys, state),
            completion: SkillCompletion::current(state),
            remote: None,
            keys,
            rows: Vec::new(),
        }
    }

    pub(super) fn filter(&self) -> Option<&str> {
        self.completion.as_ref().map(|c| c.filter.as_str())
    }

    pub(super) fn invalidate(&mut self) {
        // A delayed insert must not become valid again after navigating
        // away and back to the same row or returning to the terminal.
        self.ticket = Uuid::new_v4();
        self.pointer.invalidate();
    }

    fn owner(keys: &RandomState, state: &AppState) -> u64 {
        keys.hash_one((
            state.session_id,
            &state.workspace_root,
            state.transcript_epoch,
            state.mode,
            &state.active_agent,
            state.displayed_model(),
            state.composer.chars(),
            state.composer.cursor(),
            state.composer.selection(),
        ))
    }

    pub(super) fn current(&self, state: &AppState) -> bool {
        Self::owner(&self.keys, state) == self.owner
    }

    pub(super) fn label_key(&self, id: &str, label: &str) -> u64 {
        self.keys.hash_one((id, label))
    }

    fn fingerprint(&self, skill: &SkillDefinition) -> u64 {
        self.keys.hash_one((
            &skill.id,
            &skill.name,
            &skill.description,
            skill.autoinvoke,
            &skill.path,
            skill.scope == ConfigScope::Project,
            &skill.body,
        ))
    }

    pub(super) fn remember(&mut self, skill: &SkillDefinition) {
        self.rows.push(self.fingerprint(skill));
    }

    pub(super) fn append_remote(
        &mut self,
        listing: Option<RemoteSkills>,
        rows: &mut Vec<(String, String)>,
    ) {
        let known = |name: &str| {
            listing.as_ref().is_some_and(|catalog| {
                catalog
                    .entries
                    .iter()
                    .any(|(_, server)| server.eq_ignore_ascii_case(name))
            })
        };
        // A colon can belong to a filename or a drive-relative path.
        // Never replace it as a qualified mention without a visible namespace.
        if self
            .completion
            .as_ref()
            .and_then(|edit| qualified_id(&edit.filter))
            .is_some_and(|server| !known(server))
        {
            self.completion = None;
        }
        if let Some(edit) = self.completion.as_mut() {
            // A trailing colon is punctuation on a local mention, but
            // starts a namespace when that server actually offers skills.
            if let Some((dots, rest)) = edit.punctuation.split_once(':') {
                let namespace = format!("{}{dots}", edit.filter);
                if known(&namespace) {
                    edit.filter = format!("{namespace}:");
                    edit.punctuation = rest.to_owned();
                }
            }
        }
        let Some(listing) = listing else { return };
        rows.extend(
            listing
                .entries
                .iter()
                .map(|(id, server)| (id.clone(), format!("MCP {server}"))),
        );
        self.remote = Some(listing);
    }

    pub(super) fn remote_row(&self, index: usize) -> Option<&(String, String)> {
        self.remote
            .as_ref()?
            .entries
            .get(index.checked_sub(self.rows.len())?)
    }

    pub(super) fn unchanged(&self, index: usize, skill: &SkillDefinition) -> bool {
        self.rows.get(index) == Some(&self.fingerprint(skill))
    }
}

fn safe_skill_filter(ch: char) -> bool {
    !super::palette::unsafe_character(ch)
        && !matches!(
            ch,
            '\u{00ad}' | '\u{180e}' | '\u{200b}' | '\u{2060}'..='\u{2065}' | '\u{feff}'
        )
}

pub(super) fn skill_label(skill: &SkillDefinition) -> String {
    let fields = [
        skill.name.as_str(),
        skill.description.as_deref().unwrap_or_default(),
    ];
    let mut label = fields
        .into_iter()
        .filter(|field| !field.is_empty() && *field != skill.id)
        .filter(|field| {
            !super::editor::sensitive_line(field) && field.chars().all(safe_skill_filter)
        })
        .collect::<Vec<_>>()
        .join(" · ");
    if !skill.autoinvoke {
        label.insert_str(0, "Manual · ");
    }
    label.chars().take(256).collect()
}

const QUERY_LIMIT: usize = 256;

// Count Unicode scalar values like the search engine does. The byte check
// keeps an oversized paste out of both the query and the transcript scan.
fn valid_query(text: &str, remaining: usize) -> bool {
    text.len() <= remaining * 4
        && text.chars().count() <= remaining
        && text.chars().all(super::find::safe_character)
}

fn directory_path(raw: &str) -> Option<&str> {
    if let Some(quote @ ('\'' | '"')) = raw.chars().next() {
        raw[1..].strip_suffix(quote)
    } else {
        Some(raw)
    }
}

impl AppState {
    pub(super) fn local_alias(&self, name: &str) -> Option<&'static str> {
        let mapped = match name.to_ascii_lowercase().as_str() {
            "new" => "clear",
            "resume" | "continue" => "sessions",
            "agents" => "agent",
            "models" => "model",
            "projects" | "project" => "open",
            "mcp" => "mcps",
            "worktree" => "worktrees",
            "tab" => "tabs",
            "queued-prompts" => "queue",
            "images" => "media",
            "problems" => "diagnostics",
            "settings" | "theme" | "themes" => "view",
            "thinking" | "effort" => "variants",
            "usage" => "status",
            "docs" => "help",
            "quit" | "q" => "exit",
            _ => return None,
        };
        (!self
            .commands
            .iter()
            .any(|row| row.name.eq_ignore_ascii_case(name))
            && self
                .commands
                .iter()
                .any(|row| row.is_builtin() && row.name == mapped))
        .then_some(mapped)
    }

    /// The reducer describes a possible navigation. Only the original,
    /// literal draft can authorize the host to perform it.
    pub(super) fn owns_directory_argument(&self, path: Option<&str>) -> bool {
        if self.direct_command_id().is_none()
            || self.composer.selection().is_some()
            || self.composer.has_recall_draft()
        {
            return false;
        }
        let draft = self.composer.text();
        let Some((verb, args)) = draft.split_once(char::is_whitespace) else {
            return false;
        };
        if !verb.eq_ignore_ascii_case("/cd") || draft.contains(char::is_control) {
            return false;
        }
        let raw = args.trim();
        if raw == "--reset" {
            return path.is_none();
        }
        let Some(value) = directory_path(raw) else {
            return false;
        };
        !value.is_empty() && path == Some(value)
    }

    pub(super) fn theme_alias(&self, name: &str) -> bool {
        (name.eq_ignore_ascii_case("theme") || name.eq_ignore_ascii_case("themes"))
            && self.local_alias(name) == Some("view")
    }

    pub(super) fn typed_navigation(&mut self) -> Option<Vec<Effect>> {
        let draft = self.composer.text();
        let body = draft.strip_prefix('/')?;
        let (name, args) = body.split_once(char::is_whitespace).unwrap_or((body, ""));
        // An open palette owns no-argument selections (including when the
        // user moved the highlighted row away from an exact match).
        if body == name && self.overlay.is_completion() {
            return None;
        }
        // These aliases accept a filter. Keep /view and project-defined
        // commands on their own argument paths.
        if self.theme_alias(name) {
            self.typed_themes(args);
            return Some(Vec::new());
        }
        if name.eq_ignore_ascii_case("settings")
            && self.local_alias(name) == Some("view")
            && !args.trim().is_empty()
        {
            self.typed_settings(args);
            return Some(Vec::new());
        }
        let folder = name.eq_ignore_ascii_case("open");
        let name = self.local_alias(name).unwrap_or(name);
        if !self
            .commands
            .iter()
            .any(|row| row.is_builtin() && row.name.eq_ignore_ascii_case(name))
        {
            return None;
        }
        if args.trim().is_empty()
            && matches!(
                name.to_ascii_lowercase().as_str(),
                "exit"
                    | "variants"
                    | "cd"
                    | "status"
                    | "sessions"
                    | "model"
                    | "agent"
                    | "help"
                    | "parent"
                    | "child"
                    | "view"
                    | "open"
                    | "worktrees"
                    | "move"
                    | "reload"
                    | "media"
                    | "lineage"
            )
        {
            let index = self
                .commands
                .iter()
                .position(|row| row.is_builtin() && row.name.eq_ignore_ascii_case(name))?;
            return Some(self.select_slash_command(index));
        }
        match name.to_ascii_lowercase().as_str() {
            "undo" | "redo" if args.trim().eq_ignore_ascii_case("turn") => {
                let undo = name.eq_ignore_ascii_case("undo");
                if self.direct_command_id().is_none()
                    || draft.contains(['\n', '\r', '\t'])
                    || self.has_files()
                    || self.composer.has_recall_draft()
                    || !self.tab_idle()
                    || self.worker_parent.is_some()
                    || !self.tabs.running.is_empty()
                {
                    self.push_notice(NoticeKind::Warning, "Type /undo turn or /redo turn directly in an idle chat. Ctrl+P keeps your draft.");
                } else if !undo && self.turn_redo.is_none() {
                    self.push_notice(
                        NoticeKind::Warning,
                        "No undone turn to restore in this chat.",
                    );
                } else {
                    self.composer.clear();
                    self.overlay = Overlay::None;
                    self.suppress_repeat = true;
                    if undo {
                        self.open_navigation(true, "");
                    } else if let Some(id) = self.turn_redo {
                        return Some(vec![Effect::ReviewTurnRedo(id)]);
                    }
                }
            }
            "fast" => return Some(self.review_fast(true)),
            "tabs" => return Some(self.tab_command(args)),
            "sessions"
                if args
                    .split_whitespace()
                    .next()
                    .is_some_and(|name| name.eq_ignore_ascii_case("pin")) =>
            {
                return Some(self.pinned_command(args))
            }
            "status" if args.trim().eq_ignore_ascii_case("history") => {
                self.open_usage_history();
                return Some(Vec::new());
            }
            "status" if args.trim().eq_ignore_ascii_case("mcp") => {
                self.suppress_repeat = true;
                return Some(
                    self.mcp_status_request()
                        .map(Effect::ShowMcpStatus)
                        .into_iter()
                        .collect(),
                );
            }
            "highlights" => {
                self.open_highlights(true);
                return Some(Vec::new());
            }
            "stats" => return Some(self.open_stats(args.trim(), true)),
            "mcps" => return Some(self.request_mcp(args.trim(), true)),
            "debug" => return Some(self.open_debug(args.trim(), true)),
            "todos" => {
                self.open_todos(true);
                return Some(Vec::new());
            }
            "diagnostics" => {
                self.open_diagnostics(args.trim(), true);
                return Some(Vec::new());
            }
            "queue" => {
                return Some(self.queue_request(super::queue::QueueAction::Inspect { slash: true }))
            }
            "exit" | "status" | "parent" | "help" | "view" | "reload" | "media" | "lineage" => {
                self.push_notice(NoticeKind::Warning, format!("/{name} takes no arguments."));
            }
            "open" | "worktrees" | "move" => {
                use super::workspace::WorkspaceList;
                if args.chars().any(char::is_control) {
                    self.push_notice(NoticeKind::Warning, "Use one line for a folder or filter.");
                    return Some(Vec::new());
                }
                let list = if folder {
                    WorkspaceList::Folder(args.trim().into())
                } else if name.eq_ignore_ascii_case("move") {
                    WorkspaceList::Move
                } else if name.eq_ignore_ascii_case("worktrees") {
                    WorkspaceList::Worktrees
                } else {
                    WorkspaceList::Projects
                };
                let query = if folder {
                    String::new()
                } else {
                    args.trim().to_owned()
                };
                return Some(self.workspace_command(Some(list), query, true));
            }
            "child" => {
                let relative = match args.trim().to_ascii_lowercase().as_str() {
                    "first" => RelativeSession::FirstChild,
                    "next" => RelativeSession::NextSibling,
                    "prev" | "previous" => RelativeSession::PreviousSibling,
                    _ => {
                        self.push_notice(
                            NoticeKind::Warning,
                            "Use /child, /child next or /child prev.",
                        );
                        return Some(Vec::new());
                    }
                };
                self.composer.clear();
                self.overlay = Overlay::None;
                return Some(self.open_relative(relative));
            }
            "copy" => return Some(self.copy_request()),
            "editor" => return Some(self.request_editor(true)),
            "skills" if self.worker_parent.is_some() => self.worker_notice(),
            "skills" => {
                self.composer.clear();
                self.overlay = Overlay::None;
                return Some(vec![Effect::OpenSkills(args.trim().to_owned())]);
            }
            "find" | "timeline" => {
                self.composer.clear();
                let complete = valid_query(args, QUERY_LIMIT)
                    && body
                        .chars()
                        .find(|ch| ch.is_whitespace())
                        .is_none_or(super::find::safe_character);
                self.set_navigation(
                    name.eq_ignore_ascii_case("timeline"),
                    complete.then(|| args.trim()),
                );
            }
            "cd" | "variants" if self.worker_parent.is_some() => self.worker_notice(),
            "cd" | "variants" if self.busy || self.cancelling => {
                self.push_notice(NoticeKind::Warning, "Wait for this turn to finish first.")
            }
            "cd" => {
                self.suppress_repeat = true;
                let raw = args.trim();
                let Some(path) = directory_path(raw) else {
                    self.push_notice(
                        NoticeKind::Warning,
                        "Close the quote around the directory first.",
                    );
                    return Some(Vec::new());
                };
                if path.is_empty() || args.chars().any(char::is_control) {
                    self.push_notice(
                        NoticeKind::Warning,
                        "Use /cd path or /cd --reset to return to the workspace root.",
                    );
                } else if let Some(session) = self.session_id {
                    self.overlay = Overlay::None;
                    return Some(vec![Effect::ChangeDirectory {
                        session,
                        path: (raw != "--reset").then(|| path.to_owned()),
                    }]);
                }
            }
            "variants" => {
                let effort = if args.trim().eq_ignore_ascii_case("default") {
                    None
                } else if let Some(effort) = opencode_core::provider::ReasoningEffort::parse(args) {
                    Some(effort)
                } else {
                    self.push_notice(
                        NoticeKind::Warning,
                        "Use /variants to see available reasoning efforts.",
                    );
                    return Some(Vec::new());
                };
                self.overlay = Overlay::None;
                return Some(self.stage_variant(Effect::SetVariant(effort), true));
            }
            "rename" => return Some(self.request_active_rename(true)),
            _ => return None,
        }
        Some(Vec::new())
    }

    pub(super) fn relative_available(&self) -> bool {
        !self.busy
            && !self.cancelling
            && self.user_shell == UserShell::Off
            && self.overlay.is_none()
            && self.pending_permission.is_none()
            && self.pending_question.is_none()
            && self.pending_secret.is_none()
            && self.composer.is_empty()
            && !self.has_files()
            && self.queued().is_none()
    }

    pub(super) fn open_relative(&mut self, relative: RelativeSession) -> Vec<Effect> {
        if self.busy || self.cancelling {
            self.push_notice(NoticeKind::Warning, "Wait for the turn to finish first.");
        } else if !self.relative_available() {
            self.push_notice(
                NoticeKind::Warning,
                "Keep this draft here. Stash it or finish it before switching chats.",
            );
        } else if self.worker_parent.is_none() && relative == RelativeSession::Parent {
            self.push_notice(NoticeKind::Info, "This chat has no parent.");
        } else if let Some(session) = self.session_id {
            return vec![Effect::OpenRelative { session, relative }];
        }
        Vec::new()
    }

    pub(super) fn open_navigation(&mut self, prompts_only: bool, query: &str) {
        self.set_navigation(
            prompts_only,
            valid_query(query, QUERY_LIMIT).then_some(query),
        );
    }

    // None means a rejected filter. The empty string is a normal request
    // to browse the conversation and must never stand in for a rejection.
    fn set_navigation(&mut self, prompts_only: bool, query: Option<&str>) {
        if matches!(&self.overlay, Overlay::Navigation { owner, .. } if *owner==(self.session_id,self.transcript_epoch))
        {
            self.invalidate_navigation_page();
        } else {
            self.navigation_page = None;
        }
        let hits = query.map_or_else(Vec::new, |query| {
            super::find::search(self, prompts_only, query, self.transcript_width)
        });
        let previous = match &self.overlay {
            Overlay::Navigation {
                owner,
                prompts_only: true,
                matches,
                selected,
                ..
            } if prompts_only && *owner == (self.session_id, self.transcript_epoch) => {
                matches.get(*selected).copied()
            }
            _ => None,
        };
        let super::find::Selection {
            matches,
            selected,
            counts,
            ..
        } = super::find::Selection::new(&hits, previous);
        // Editing the filter must not renew a stale clipboard review.
        let timeline = match &mut self.overlay {
            Overlay::Navigation {
                owner, timeline, ..
            } if prompts_only && *owner == (self.session_id, self.transcript_epoch) => {
                if let Some(menu) = timeline {
                    menu.invalidate_rows();
                }
                timeline.take()
            }
            _ => None,
        };
        self.overlay = Overlay::Navigation {
            owner: (self.session_id, self.transcript_epoch),
            prompts_only,
            timeline,
            filter_rejected: query.is_none(),
            query: query.unwrap_or_default().to_owned(),
            matches,
            counts,
            occurrence: 0,
            selected,
        };
    }

    pub(super) fn clear_navigation_filter(&mut self) {
        let Overlay::Navigation {
            owner,
            prompts_only,
            query,
            filter_rejected,
            ..
        } = &self.overlay
        else {
            return;
        };
        if *owner != (self.session_id, self.transcript_epoch) {
            self.close_overlay();
        } else if !self.directory_blurred && (*filter_rejected || !query.is_empty()) {
            self.suppress_repeat = true;
            self.navigation_page = Some(Default::default());
            self.open_navigation(*prompts_only, "");
        }
    }

    pub(super) fn edit_navigation(&mut self, input: Option<&str>) {
        if let Overlay::Navigation {
            owner,
            prompts_only,
            query,
            filter_rejected,
            ..
        } = &self.overlay
        {
            if *owner != (self.session_id, self.transcript_epoch) {
                self.close_overlay();
                return;
            }
            if *filter_rejected {
                return;
            }
            if input.is_some_and(|text| {
                !valid_query(text, QUERY_LIMIT.saturating_sub(query.chars().count()))
            }) {
                self.set_navigation(*prompts_only, None);
                self.suppress_repeat = true;
                return;
            }
        }
        let skill = matches!(self.overlay, Overlay::Skills { .. });
        if let Some(menu) = &mut self.skill_menu {
            menu.invalidate();
            if skill {
                if !menu.focused {
                    return;
                }
                menu.widest = 0;
                menu.remote_width = 0;
            }
        }
        let query = match &mut self.overlay {
            Overlay::Navigation { query, .. } | Overlay::Skills { query, .. } => query,
            _ => return,
        };
        let before = query.trim().to_owned();
        if let Some(text) = input {
            let remaining = QUERY_LIMIT.saturating_sub(query.chars().count());
            if skill
                && (text.len() > remaining * 4
                    || text.chars().count() > remaining
                    || !text.chars().all(safe_skill_filter))
            {
                if let Overlay::Skills { matches, .. } = &mut self.overlay {
                    matches.clear();
                }
                self.suppress_repeat = true;
                return;
            }
            query.push_str(text);
        } else {
            super::palette::erase_filter_grapheme(query);
        }
        match &mut self.overlay {
            Overlay::Navigation {
                prompts_only,
                query,
                ..
            } => {
                if !*prompts_only && query.trim() == before {
                    return;
                }
                let args = (*prompts_only, query.clone());
                self.open_navigation(args.0, &args.1);
            }
            Overlay::Skills {
                rows,
                query,
                matches,
                selected,
            } => {
                let needle = query.trim().trim_start_matches('@').to_lowercase();
                matches.clear();
                *selected = 0;
                for (index, (id, label)) in rows.iter().enumerate() {
                    if id.to_ascii_lowercase().contains(&needle)
                        || label.to_lowercase().contains(&needle)
                    {
                        if id == query.trim().trim_start_matches('@') {
                            *selected = matches.len();
                        }
                        if let Some(menu) = &mut self.skill_menu {
                            if let Some((alias, server)) = menu.remote_row(index) {
                                // List marker, @, two spaces, full badge, both borders.
                                let cells = alias.len() + server.len() + 11;
                                menu.remote_width = menu.remote_width.max(cells as u16);
                            } else if !label.is_empty() {
                                let cells = ratatui::text::Span::raw(label.as_str()).width();
                                menu.widest = menu.widest.max(5 + id.len() + cells);
                            }
                        }
                        matches.push(index);
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn insert_skill(&mut self, id: String) {
        let menu = self.skill_menu.take();
        let remote = menu
            .as_ref()
            .and_then(|m| m.remote.as_ref())
            .is_some_and(|r| r.entries.iter().any(|(name, _)| name == &id));
        let completion = menu.and_then(|m| m.completion);
        self.close_overlay();
        self.suppress_repeat = true;
        if self.worker_parent.is_some()
            || (!remote && !opencode_integrations::config::valid_skill_mention_id(&id))
        {
            return;
        }
        let mention = format!("@{id}");
        // Replacing the exact current MCP token can still add its
        // separator. Any second occurrence is a real duplicate.
        let replacing = remote && completion.as_ref().is_some_and(|edit| edit.filter == id);
        if self
            .composer
            .text()
            .split_whitespace()
            .filter(|token| opencode_tools::skill::mention_stem(token) == mention)
            .nth(usize::from(replacing))
            .is_some()
        {
            self.push_notice(NoticeKind::Info, format!("{mention} already in draft."));
            return;
        }
        let cursor = self.composer.cursor();
        let chars = self.composer.chars();
        if let Some(edit) = completion {
            if !self
                .composer
                .skill_completion_available(edit.start..edit.end)
            {
                return;
            }
            let space = if chars.get(edit.end).is_some_and(|c| c.is_whitespace()) {
                ""
            } else {
                " "
            };
            self.composer.replace_token(
                edit.start,
                edit.end,
                &format!("{mention}{}{space}", edit.punctuation),
            );
            return;
        }
        let before = if cursor > 0 && !chars[cursor - 1].is_whitespace() {
            " "
        } else {
            ""
        };
        let after = if chars.get(cursor).is_some_and(|ch| ch.is_whitespace()) {
            ""
        } else {
            " "
        };
        self.composer
            .insert_str(&format!("{before}{mention}{after}"));
    }

    pub(super) fn jump_to_entry(&mut self, index: usize) {
        if index >= self.transcript.len() {
            return;
        }
        if matches!(self.overlay, Overlay::Navigation { .. })
            && matches!(self.transcript[index], TranscriptEntry::Compaction { .. })
            && self.summary_preview(index)
        {
            self.folded_summaries.insert(index, false);
        }
        if self.navigation_page.take().is_some() {
            self.picker_barrier = true;
        }
        self.overlay = Overlay::None;
        self.selected_tool =
            matches!(self.transcript[index], TranscriptEntry::Tool(_)).then(|| {
                self.transcript[..index]
                    .iter()
                    .filter(|entry| matches!(entry, TranscriptEntry::Tool(_)))
                    .count()
            });
        self.follow_latest = false;
        self.find_focus = None;
        self.navigation_cursor = Some(index);
        self.pending_jump = Some(index);
        self.viewport_padding = 0;
        self.scrollbar_input = None;
        self.scroll_back = 0;
    }

    pub(super) fn adjacent_prompt(&mut self, forward: bool) {
        self.adjacent_message(forward, true);
    }

    /// Navigate submitted prompts and nonempty assistant messages. A tool,
    /// thought or notice between text fragments is not a message boundary.
    pub(super) fn adjacent_message(&mut self, forward: bool, prompts_only: bool) {
        let cursor = if self.follow_latest {
            None
        } else {
            self.navigation_cursor.or(self.viewport_entry)
        };
        let visible = super::export::VisibleText::new(self);
        let prompt = |index: usize, text: &str| {
            if self.prompt_folded(index) {
                // The folded label itself is a target. Avoid scanning an
                // arbitrarily long body just to visit that label.
                return !opencode_core::agent::starts_with_background_result(text);
            }
            // Text in a multipart prompt is still a real user boundary,
            // even when the typed words resemble an attachment label.
            if self.partial_prompts.contains(&index) || self.prompt_rows.contains_key(&index) {
                return !text.trim().is_empty()
                    && !opencode_core::agent::contains_background_result(text);
            }
            visible.part(index).is_some() && !text.trim().is_empty()
        };
        let mut previous_id = None;
        let mut target = None;
        for (index, entry) in self.transcript.iter().enumerate() {
            match entry {
                TranscriptEntry::User { text } if prompt(index, text) => previous_id = None,
                TranscriptEntry::Assistant { message_id, text }
                    if !prompts_only
                        && !text.trim().is_empty()
                        && previous_id != Some(*message_id)
                        && visible.part(index).is_some() =>
                {
                    previous_id = Some(*message_id);
                }
                _ => continue,
            }
            if forward {
                if cursor.is_some_and(|n| index > n) {
                    target = Some(index);
                    break;
                }
            } else if index < cursor.unwrap_or(usize::MAX) {
                target = Some(index);
            } else {
                break;
            }
        }
        if let Some(index) = target {
            self.jump_to_entry(index);
        } else if forward {
            self.selected_tool = None;
            self.follow_latest();
        }
    }
}
