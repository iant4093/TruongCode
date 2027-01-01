//! Slash-command registry and `@file` fuzzy completion.
//!
//! Everything in this module is deterministic and terminal-free so it can be
//! unit-tested directly:
//!
//! * [`BuiltinCommand`] / [`SlashCommand`] describe the built-in palette
//!   (`/plan`, `/build`, `/compact`, `/undo`, `/redo`, `/clear`, `/model`,
//!   `/sessions`, `/agent`) plus any user/project
//!   `.opencode/commands/*.md` templates loaded by `opencode-integrations`;
//! * [`fuzzy_match`] and [`filter_files`] implement the `@file` subsequence
//!   matcher and ranking;
//! * [`list_workspace_files`] walks the workspace through the `ignore` crate so
//!   `.gitignore` / hidden-file rules are respected. The walk is bounded and
//!   the returned slice is chosen directory-diversely (round-robin across the
//!   directory tree) instead of taking an alphabetical prefix;
//! * [`search_workspace_files`] is the pure server-side ranked search helper
//!   (bounded walk + [`filter_files`]) so a host can answer `@` queries
//!   without shipping the whole index.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use opencode_integrations::config::CommandDefinition;

use super::file_search::Access;

/// Upper bound on workspace files indexed for `@file` completion.
pub const MAX_WORKSPACE_FILES: usize = 200;

/// Maximum number of candidate paths collected from one workspace walk before
/// the directory-diverse selection picks the `limit` entries to return.
///
/// The walk stops as soon as the budget is reached; together with the
/// per-bucket quota and the wall-clock budget this bounds huge repositories.
/// 4,096 candidates are enough to give every two-level directory bucket
/// representation in the `@` menu.
pub const MAX_WORKSPACE_CANDIDATES: usize = 4096;

/// Normal per-worker time budget for the menu index. Slow workers get a
/// bounded initial sample (see `WalkDeadline`) before returning partial data.
pub const WORKSPACE_WALK_TIME_BUDGET: Duration = Duration::from_millis(120);

/// Per-directory-bucket candidate quota used by [`list_workspace_files`].
///
/// A bucket is the first two directory components of a path (`crates/tui`,
/// `apps/desktop`, `src/components`, ...). The walk keeps at most this many
/// files per bucket (the lexicographically smallest ones), so a single huge
/// folder cannot swallow the candidate budget — the first version of the
/// parallel walk returned only `src/` and `tests/` candidates on a 10k-file
/// workspace because one worker filled the whole budget first.
const WORKSPACE_BUCKET_QUOTA: usize = 16;

/// Candidate budget for [`search_workspace_files`]. It is much larger than the
/// menu index so a query for a rare, deep path still finds it: `@` search does
/// not use bucket quotas and walks the whole tree when it fits the budget.
pub const MAX_SEARCH_CANDIDATES: usize = 65536;

/// Normal per-worker time budget for [`search_workspace_files`].
pub const SEARCH_WALK_TIME_BUDGET: Duration = Duration::from_millis(50);

/// An exact selection needs a definitive answer. Use the metadata
/// execution limit even when a broad search would return an early sample.
pub(super) const METADATA_CHECK_BUDGET: Duration = Duration::from_millis(300);

/// Opening a directory and loading ignore rules can consume most of a
/// worker's time slice on Windows. Keep its first small batch together, but
/// stop even an unproductive walk after four slices. Count *visited entries*
/// so a tree with few eligible files can't extend its budget indefinitely.
struct WalkDeadline {
    normal: Instant,
    hard: Instant,
    visited: usize,
}

impl WalkDeadline {
    const INITIAL_BATCH: usize = 1024;

    fn new(start: Instant, budget: Duration) -> Self {
        Self {
            normal: start + budget,
            hard: start + budget * 4,
            visited: 0,
        }
    }

    fn expired(&self, now: Instant) -> bool {
        now >= self.hard || (now >= self.normal && self.visited >= Self::INITIAL_BATCH)
    }

    fn visit(&mut self) -> bool {
        if self.expired(Instant::now()) {
            return false;
        }
        self.visited += 1;
        true
    }
}

/// Directory-bucket key of a normalized directory path: its first up to two
/// components (the empty string for the workspace root).
fn dir_bucket_key(directory: &str) -> &str {
    match directory.find('/') {
        Some(second) => {
            let rest = &directory[second + 1..];
            match rest.find('/') {
                Some(third) => &directory[..second + 1 + third],
                None => directory,
            }
        }
        None => directory,
    }
}

/// Directory-bucket key of a normalized file path: its parent directory
/// truncated to the first up to two components (root files use `""`).
fn file_bucket_key(path: &str) -> &str {
    match path.rfind('/') {
        Some(separator) => dir_bucket_key(&path[..separator]),
        None => "",
    }
}

/// Insert one path into its two-level directory bucket, keeping at most
/// `quota` lexicographically smallest paths per bucket. Returns `true` when
/// the bucket grew (the path was kept without replacing another one).
fn quota_insert(buckets: &mut HashMap<String, Vec<String>>, path: String, quota: usize) -> bool {
    let key = file_bucket_key(&path).to_owned();
    let Some(bucket) = buckets.get_mut(key.as_str()) else {
        buckets.insert(key, vec![path]);
        return true;
    };
    if bucket.len() < quota {
        bucket.push(path);
        return true;
    }
    let mut worst = 0usize;
    for index in 1..bucket.len() {
        if bucket[index] > bucket[worst] {
            worst = index;
        }
    }
    if path < bucket[worst] {
        bucket[worst] = path;
    }
    false
}

/// Upper bound on items shown in one completion popup.
///
/// Raised from 8 to 9 in T58 (for `/redo`) and from 9 to 10 in T98 (for
/// `/agent`) so the full builtin palette plus the first custom `/command`
/// stays visible on an empty query.
pub const MAX_COMPLETION_ITEMS: usize = 10;

/// Built-in slash commands, in palette display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinCommand {
    /// Switch the active session to read-only PLAN mode.
    Plan,
    /// Switch the active session back to BUILD mode.
    Build,
    /// Compact the current conversation context.
    Compact,
    /// Restore the latest snapshot for the current session.
    Undo,
    /// Redo the most recently undone snapshot for the current session (T58).
    Redo,
    /// Start a fresh session and clear the transcript.
    Clear,
    /// Open the model picker.
    Model,
    /// Open the session switcher.
    Sessions,
    /// Open the primary-agent picker or select a primary agent (T98).
    Agent,
    /// Stage an explicit local file for the next prompt.
    Attach,
    /// Explicit request to stage a local clipboard image.
    PasteImage,
    /// Remove a staged file by index or clear all staged files.
    Detach,
    /// Fork the entire chat or a selected turn prefix.
    Fork,
    /// Browse the conversation by prompt.
    Timeline,
    /// Find messages in the displayed transcript.
    Find,
    /// Change the active session title.
    Rename,
    /// Return from a worker to its parent.
    Parent,
    /// Open the keymap.
    Help,
    /// Change the session directory.
    Cd,
    /// Choose the reasoning effort.
    Variants,
    /// Show local runtime and usage details.
    Status,
    /// Confirm leaving the terminal.
    Exit,
    /// Copy visible conversation text or the current chat ID.
    Copy,
    /// Browse and insert a skill mention into the composer.
    Skills,
    /// Edit the prompt with the user's external editor.
    Editor,
    /// Inspect the first worker in this conversation.
    Child,
    /// Adjust transcript presentation locally.
    View,
    /// Open a recent project or preview a local folder.
    Open,
    /// Browse Git worktrees without creating or removing checkouts.
    Worktrees,
    /// Rebuild this workspace's runtime from disk.
    Reload,
    /// Review a single direct prompt for premium Fast processing.
    Fast,
    /// Focus, close and reopen chat tabs without deleting saved sessions.
    Tabs,
    /// Review waiting prompts without sending them.
    Queue,
    /// View staged and visible attachments.
    Media,
    /// Inspect the latest in-memory language-server results.
    Diagnostics,
    /// Review a readable local copy of the displayed transcript.
    Export,
    /// Workspace usage and activity over retained history.
    Stats,
    /// Navigate independent local forks.
    Lineage,
    /// Private system information, panel and activity console.
    Debug,
    /// Move the current chat to a known project or worktree.
    Move,
    /// Browse live, globally configured MCP servers.
    Mcps,
    /// Store a provider API key locally via a masked field.
    Connect,
    /// Add or rotate a shell secret in a separate masked field.
    Secret,
    /// Review the active chat's background shell jobs.
    Jobs,
    /// Open the active chat's interactive terminal.
    Terminal,
    /// Browse workers in this chat without exposing their transcripts.
    Workers,
    /// Inspect verified file changes from this terminal's current chat.
    Diff,
    /// Review the displayed chat’s task list.
    Todos,
    /// Review the trusted, global consent for terminal chat actions.
    Handoffs,
    /// Ask a reviewed, one-shot question outside the transcript.
    Aside,
    /// Start or manage one explicitly approved foreground goal.
    Goal,
    /// Review local text or a nonrecursive workspace folder listing.
    Context,
    /// Preview a configured local reference by name.
    Reference,
    /// Prepare an editable project-instructions prompt.
    Init,
    /// Fallback in a loaded terminal catalog without a custom review.
    Review,
    /// Review and forget saved allows for the current project.
    Approvals,
    /// Check and confirm a signed standalone CLI update.
    Update,
    /// Read the changes bundled with this version.
    Highlights,
}

impl BuiltinCommand {
    /// Every built-in command in palette order.
    pub const ALL: [BuiltinCommand; 58] = [
        BuiltinCommand::Plan,
        BuiltinCommand::Build,
        BuiltinCommand::Compact,
        BuiltinCommand::Undo,
        BuiltinCommand::Redo,
        BuiltinCommand::Clear,
        BuiltinCommand::Model,
        BuiltinCommand::Sessions,
        BuiltinCommand::Agent,
        BuiltinCommand::Attach,
        BuiltinCommand::Detach,
        BuiltinCommand::Fork,
        BuiltinCommand::Timeline,
        BuiltinCommand::Find,
        BuiltinCommand::Rename,
        BuiltinCommand::Parent,
        BuiltinCommand::Help,
        BuiltinCommand::Cd,
        BuiltinCommand::Variants,
        BuiltinCommand::Status,
        BuiltinCommand::Exit,
        BuiltinCommand::Copy,
        BuiltinCommand::Skills,
        BuiltinCommand::Editor,
        BuiltinCommand::Child,
        BuiltinCommand::View,
        BuiltinCommand::Open,
        BuiltinCommand::Worktrees,
        BuiltinCommand::Reload,
        BuiltinCommand::Fast,
        BuiltinCommand::Tabs,
        BuiltinCommand::Queue,
        BuiltinCommand::Media,
        BuiltinCommand::Diagnostics,
        BuiltinCommand::Export,
        BuiltinCommand::Stats,
        BuiltinCommand::Lineage,
        BuiltinCommand::Debug,
        BuiltinCommand::Move,
        BuiltinCommand::Mcps,
        BuiltinCommand::Connect,
        BuiltinCommand::Secret,
        BuiltinCommand::PasteImage,
        BuiltinCommand::Jobs,
        BuiltinCommand::Workers,
        BuiltinCommand::Diff,
        BuiltinCommand::Todos,
        BuiltinCommand::Handoffs,
        BuiltinCommand::Aside,
        BuiltinCommand::Goal,
        BuiltinCommand::Context,
        BuiltinCommand::Reference,
        BuiltinCommand::Init,
        BuiltinCommand::Review,
        BuiltinCommand::Approvals,
        BuiltinCommand::Update,
        BuiltinCommand::Highlights,
        BuiltinCommand::Terminal,
    ];

    pub(super) fn yields_to_custom(self) -> bool {
        matches!(
            self,
            Self::Timeline
                | Self::Find
                | Self::Rename
                | Self::Parent
                | Self::Help
                | Self::Cd
                | Self::Variants
                | Self::Status
                | Self::Exit
                | Self::Copy
                | Self::Skills
                | Self::Editor
                | Self::Child
                | Self::View
                | Self::Open
                | Self::Worktrees
                | Self::Mcps
                | Self::Move
                | Self::Reload
                | Self::Fast
                | Self::Tabs
                | Self::Queue
                | Self::Jobs
                | Self::Workers
                | Self::Diff
                | Self::Todos
                | Self::Media
                | Self::Diagnostics
                | Self::Export
                | Self::Stats
                | Self::Highlights
                | Self::Lineage
                | Self::Debug
                | Self::Init
                | Self::Review
        )
    }

    /// Command name without the leading slash.
    pub const fn name(self) -> &'static str {
        match self {
            BuiltinCommand::Plan => "plan",
            BuiltinCommand::Build => "build",
            BuiltinCommand::Compact => "compact",
            BuiltinCommand::Undo => "undo",
            BuiltinCommand::Redo => "redo",
            BuiltinCommand::Clear => "clear",
            BuiltinCommand::Model => "model",
            BuiltinCommand::Sessions => "sessions",
            BuiltinCommand::Agent => "agent",
            BuiltinCommand::Attach => "attach",
            BuiltinCommand::PasteImage => "paste-image",
            BuiltinCommand::Detach => "detach",
            BuiltinCommand::Fork => "fork",
            BuiltinCommand::Timeline => "timeline",
            BuiltinCommand::Find => "find",
            BuiltinCommand::Rename => "rename",
            BuiltinCommand::Parent => "parent",
            BuiltinCommand::Help => "help",
            BuiltinCommand::Cd => "cd",
            BuiltinCommand::Variants => "variants",
            BuiltinCommand::Status => "status",
            BuiltinCommand::Exit => "exit",
            BuiltinCommand::Copy => "copy",
            BuiltinCommand::Skills => "skills",
            BuiltinCommand::Editor => "editor",
            BuiltinCommand::Child => "child",
            BuiltinCommand::View => "view",
            BuiltinCommand::Open => "open",
            BuiltinCommand::Worktrees => "worktrees",
            BuiltinCommand::Mcps => "mcps",
            BuiltinCommand::Connect => "connect",
            BuiltinCommand::Secret => "secret",
            BuiltinCommand::Move => "move",
            BuiltinCommand::Reload => "reload",
            BuiltinCommand::Fast => "fast",
            BuiltinCommand::Tabs => "tabs",
            BuiltinCommand::Queue => "queue",
            BuiltinCommand::Media => "media",
            BuiltinCommand::Jobs => "jobs",
            BuiltinCommand::Terminal => "terminal",
            BuiltinCommand::Workers => "workers",
            BuiltinCommand::Diff => "diff",
            BuiltinCommand::Todos => "todos",
            BuiltinCommand::Handoffs => "handoffs",
            BuiltinCommand::Approvals => "approvals",
            BuiltinCommand::Update => "update",
            BuiltinCommand::Highlights => "highlights",
            BuiltinCommand::Aside => "btw",
            BuiltinCommand::Goal => "goal",
            BuiltinCommand::Context => "context",
            BuiltinCommand::Reference => "reference",
            BuiltinCommand::Init => "init",
            BuiltinCommand::Review => "review",
            BuiltinCommand::Diagnostics => "diagnostics",
            BuiltinCommand::Export => "export",
            BuiltinCommand::Stats => "stats",
            BuiltinCommand::Lineage => "lineage",
            BuiltinCommand::Debug => "debug",
        }
    }

    /// One-line description shown in the palette and help overlay.
    pub const fn description(self) -> &'static str {
        match self {
            BuiltinCommand::Plan => "Switch to PLAN mode (read-only)",
            BuiltinCommand::Build => "Switch to BUILD mode",
            BuiltinCommand::Compact => "Compact the conversation context",
            BuiltinCommand::Undo => "Undo file changes · /undo turn reviews chat too",
            BuiltinCommand::Redo => "Redo file changes · /redo turn reviews chat too",
            BuiltinCommand::Clear => "Start a fresh session and clear the transcript",
            BuiltinCommand::Model => "Switch the active model",
            BuiltinCommand::Sessions => "Browse, rename, delete · /sessions pin N",
            BuiltinCommand::Agent => "Switch the active primary agent (T98)",
            BuiltinCommand::Attach => "Stage an image, PDF, audio or video by path",
            BuiltinCommand::PasteImage => "Stage a local clipboard image without sending",
            BuiltinCommand::Detach => "Remove a staged file by number or all",
            BuiltinCommand::Timeline => "Jump to a sent prompt · /timeline [filter]",
            BuiltinCommand::Find => "Find messages in this chat · Ctrl+F or /find text",
            BuiltinCommand::Rename => "Rename this chat with /rename title",
            BuiltinCommand::Parent => "Open the parent of this worker chat",
            BuiltinCommand::Help => "Show keys and commands · F1",
            BuiltinCommand::Cd => "Set the chat directory with /cd path or /cd --reset",
            BuiltinCommand::Variants => "Choose reasoning effort · /effort or /thinking",
            BuiltinCommand::Status => {
                "Context and cache · /usage history for steps · /status mcp for servers"
            }
            BuiltinCommand::Exit => "Confirm exit · /quit or /q",
            BuiltinCommand::Editor => "Edit a draft in VISUAL or EDITOR · Ctrl+X E",
            BuiltinCommand::Child => "First worker · /child next or prev for siblings",
            BuiltinCommand::View => "Display and input · F3 or /settings [filter]",
            BuiltinCommand::Open => "Recent projects · /projects or /open <folder>",
            BuiltinCommand::Worktrees => "Browse Git worktrees · Ctrl+X W",
            BuiltinCommand::Mcps => "View or toggle global MCP servers for this workspace",
            BuiltinCommand::Connect => "Save a provider API key in a masked local form",
            BuiltinCommand::Secret => {
                "Save a shell secret · /secret [NAME] then enter its value privately"
            }
            BuiltinCommand::Move => "Move chat to a project or Git worktree after review",
            BuiltinCommand::Reload => "Reload config, prompts, skills and tools · Ctrl+X R",
            BuiltinCommand::Fast => "Review one Fast turn · est. 2× token cost · Ctrl+X F",
            BuiltinCommand::Tabs => "Browse open chats · /tabs back, forward, closed or reopen",
            BuiltinCommand::Queue => "Pause and edit waiting prompts · Ctrl+X Q",
            BuiltinCommand::Media => "Browse attachments · Ctrl+X I",
            BuiltinCommand::Jobs => "Inspect or stop this chat's background shells",
            BuiltinCommand::Terminal => "New terminal · list, hide, close, 1-4 or shell name",
            BuiltinCommand::Workers => "Browse this chat's active and inactive workers",
            BuiltinCommand::Diff => {
                "Chat edits · /diff turn · /diff worktree · /diff branch · /diff committed"
            }
            BuiltinCommand::Todos => "Review tasks and progress in this chat",
            BuiltinCommand::Handoffs => "Review terminal chat actions across all projects",
            BuiltinCommand::Update => "Check for a signed CLI update",
            BuiltinCommand::Highlights => "What's new in this version",
            BuiltinCommand::Approvals => "Review project approvals for tools and paid requests",
            BuiltinCommand::Aside => "Ask a side question · /side · review context and cost first",
            BuiltinCommand::Context => {
                "Preview local text · /context file PATH or /context dir PATH"
            }
            BuiltinCommand::Review => {
                "Review one Git change · /review [worktree|branch|committed] · draft only"
            }
            BuiltinCommand::Init => {
                "Draft repository instructions · /init [focus] · review before sending"
            }
            BuiltinCommand::Reference => {
                "List aliases or preview /reference NAME/path, optionally with #7-12"
            }
            BuiltinCommand::Goal => "Manage goal · objective, pause, resume or clear",
            BuiltinCommand::Diagnostics => "Search language-server issues · Ctrl+X L or /problems",
            BuiltinCommand::Lineage => "Browse the fork source and direct copies in this workspace",
            BuiltinCommand::Debug => "View debug info · /debug panel or /debug console",
            BuiltinCommand::Stats => "Workspace activity and estimates · /stats 7, 30, year or all",
            BuiltinCommand::Export => "Save visible prompts and replies · Ctrl+X X",
            BuiltinCommand::Skills => "Insert a skill mention · F5 or /skills filter",
            BuiltinCommand::Copy => "Copy reply · /copy id, /copy chat, /copy dir or /copy resume",
            BuiltinCommand::Fork => "Fork before a prompt · /fork N copies through turn N",
        }
    }
}

/// Where a slash command came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashCommandKind {
    /// A built-in command executed by the TUI.
    Builtin(BuiltinCommand),
    /// A user/project command template loaded from `.opencode/commands/*.md`.
    Custom,
    /// A cached prompt offered by a trusted, connected MCP server.
    McpPrompt(super::mcp_prompt::Binding),
}

/// One entry of the slash-command palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashCommand {
    /// Command name without the leading slash.
    pub name: String,
    /// One-line description.
    pub description: String,
    /// Built-in or custom template.
    pub kind: SlashCommandKind,
    /// Optional argument hint from frontmatter.
    pub hint: Option<String>,
    /// Prompt template body (custom commands only).
    pub template: Option<String>,
    /// T91: optional `agent` frontmatter value (desktop execution; the TUI
    /// applies it per invocation at send time, T98).
    pub agent: Option<String>,
    /// T91: optional `model` frontmatter value (T98: per-turn catalog override).
    pub model: Option<String>,
    /// T91: `subtask` frontmatter boolean (T98: real TUI child task).
    pub subtask: bool,
}

impl SlashCommand {
    /// Build a built-in command entry.
    pub fn builtin(command: BuiltinCommand) -> Self {
        Self {
            name: command.name().to_owned(),
            description: command.description().to_owned(),
            kind: SlashCommandKind::Builtin(command),
            hint: None,
            template: None,
            agent: None,
            model: None,
            subtask: false,
        }
    }

    /// Build a custom command entry from a loaded `.opencode/commands` file.
    pub fn from_definition(definition: &CommandDefinition) -> Self {
        let description = definition
            .description
            .clone()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "Custom command template".to_owned());
        Self {
            name: definition.name.clone(),
            description,
            kind: SlashCommandKind::Custom,
            hint: definition.argument_hint.clone(),
            template: Some(definition.body.clone()),
            agent: definition.agent.clone(),
            model: definition.model.clone(),
            subtask: definition.subtask,
        }
    }

    /// Build a custom command entry from raw parts (used by tests and embeds).
    pub fn custom(
        name: impl Into<String>,
        description: impl Into<String>,
        template: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            kind: SlashCommandKind::Custom,
            hint: None,
            template: Some(template.into()),
            agent: None,
            model: None,
            subtask: false,
        }
    }

    /// Whether this command is built in.
    pub fn is_builtin(&self) -> bool {
        matches!(self.kind, SlashCommandKind::Builtin(_))
    }

    /// T98: compact per-invocation execution summary for the palette, help
    /// overlay and tests (`agent: coach · model: x · subtask`), or `None` for
    /// plain commands and built-ins.
    pub fn overrides_summary(&self) -> Option<String> {
        let mut parts: Vec<String> = Vec::new();
        if let Some(agent) = self
            .agent
            .as_deref()
            .map(str::trim)
            .filter(|a| !a.is_empty())
        {
            parts.push(format!("agent: {agent}"));
        }
        if let Some(model) = self
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
        {
            parts.push(format!("model: {model}"));
        }
        if self.subtask {
            parts.push("subtask".to_owned());
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

/// The eight config-level built-in slash commands, in palette order.
///
/// Shared by the desktop composer menu, CLI `commands list` and the TUI: the
/// TUI-only role picker, file staging and fork commands are excluded here so
/// the desktop menu and the published CLI inventory stay unchanged. The TUI
/// palette uses [`tui_builtin_commands`] / [`collect_tui_commands`] instead.
pub fn builtin_commands() -> Vec<SlashCommand> {
    BuiltinCommand::ALL
        .iter()
        .filter(|command| {
            !command.yields_to_custom()
                && !matches!(
                    command,
                    BuiltinCommand::Agent
                        | BuiltinCommand::Attach
                        | BuiltinCommand::PasteImage
                        | BuiltinCommand::Detach
                        | BuiltinCommand::Fork
                        | BuiltinCommand::Connect
                        | BuiltinCommand::Secret
                        | BuiltinCommand::Handoffs
                        | BuiltinCommand::Approvals
                        | BuiltinCommand::Update
                        | BuiltinCommand::Terminal
                        | BuiltinCommand::Aside
                        | BuiltinCommand::Goal
                        | BuiltinCommand::Context
                        | BuiltinCommand::Reference
                )
        })
        .copied()
        .map(SlashCommand::builtin)
        .collect()
}

/// The shared eight plus unconditional terminal commands. A review
/// shortcut can be resolved only after loading the workspace catalog.
pub fn tui_builtin_commands() -> Vec<SlashCommand> {
    BuiltinCommand::ALL
        .iter()
        .copied()
        .filter(|command| *command != BuiltinCommand::Review)
        .map(SlashCommand::builtin)
        .collect()
}

/// Build the shared palette used by the desktop composer menu: the eight
/// config-level built-ins, then custom commands sorted by name (the `BTreeMap`
/// iteration order from the config loader). Hand-written custom files are
/// passed through exactly as loaded (existing loader/desktop semantics).
pub fn collect_commands(commands: &BTreeMap<String, CommandDefinition>) -> Vec<SlashCommand> {
    let mut palette = builtin_commands();
    palette.extend(commands.values().map(SlashCommand::from_definition));
    palette
}

/// Build the TUI slash palette (T98): the TUI built-ins first, then
/// custom commands sorted by name. A hand-written custom command whose
/// filename collides with a TUI built-in (for example a legacy `agent.md`
/// shadowed by the new `/agent` picker) is skipped so the TUI popup has one
/// unambiguous row per name; the config loader, desktop menu and CLI
/// `commands list` still see that file unchanged.
pub fn collect_tui_commands(commands: &BTreeMap<String, CommandDefinition>) -> Vec<SlashCommand> {
    let mut palette = tui_builtin_commands();
    palette.push(SlashCommand::builtin(BuiltinCommand::Review));
    // Preserve existing custom shortcuts when adding navigation commands.
    palette.retain(|row| {
        !matches!(row.kind, SlashCommandKind::Builtin(c)
        if c.yields_to_custom() && commands.values().any(|def| def.name.eq_ignore_ascii_case(c.name())))
    });
    palette.extend(
        commands
            .values()
            .filter(|definition| {
                !definition.name.eq_ignore_ascii_case("side")
                    && !BuiltinCommand::ALL.iter().any(|builtin| {
                        !builtin.yields_to_custom()
                            && (builtin.name() == definition.name
                                || (matches!(
                                    builtin,
                                    BuiltinCommand::Connect
                                        | BuiltinCommand::Secret
                                        | BuiltinCommand::Handoffs
                                        | BuiltinCommand::Approvals
                                        | BuiltinCommand::Update
                                        | BuiltinCommand::Terminal
                                        | BuiltinCommand::Aside
                                        | BuiltinCommand::Goal
                                        | BuiltinCommand::Context
                                        | BuiltinCommand::Reference
                                        | BuiltinCommand::Copy
                                ) && builtin.name().eq_ignore_ascii_case(&definition.name)))
                    })
            })
            .map(SlashCommand::from_definition),
    );
    palette
}

/// One fuzzy match: a quality score plus the matched char positions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuzzyMatch {
    /// Higher is a better match.
    pub score: i64,
    /// Char indices in the candidate that matched the query, in order.
    pub indices: Vec<usize>,
}

/// One ranked `@file` candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMatch {
    /// Workspace-relative path using `/` separators.
    pub path: String,
    /// Fuzzy score (higher is better).
    pub score: i64,
    /// Char indices in [`FileMatch::path`] that matched the query.
    pub indices: Vec<usize>,
}

/// Case-insensitive subsequence fuzzy matcher used by `@file` completion.
///
/// Returns `None` when `query` is not a subsequence of `candidate`. A match
/// scores consecutive characters, matches at the start of the candidate, and
/// matches right after a path separator or word separator higher, which makes
/// `tui.rs` rank `crates/tui/src/tui.rs` above scattered letter hits.
pub fn fuzzy_match(query: &str, candidate: &str) -> Option<FuzzyMatch> {
    if query.is_empty() {
        return Some(FuzzyMatch {
            score: 0,
            indices: Vec::new(),
        });
    }
    let query_chars: Vec<char> = query.chars().collect();
    fuzzy_chars(&query_chars, candidate)
}

// Keep a one-to-one mapping to the original scalar positions. A case
// conversion that expands into several characters is not a simple match.
fn match_key(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(single), None) => single,
        _ => c,
    }
}

fn word_separator(c: char) -> bool {
    matches!(c, '/' | '\\' | '_' | '-' | '.' | ' ' | ':')
}

fn fuzzy_chars(query_chars: &[char], candidate: &str) -> Option<FuzzyMatch> {
    if query_chars.len() > candidate.len() {
        return None;
    }
    let candidate_chars: Vec<char> = candidate.chars().collect();
    if query_chars.len() > candidate_chars.len() {
        return None;
    }
    // A single reverse scan finds the last viable position of each letter.
    // For example, the m after the dot in README.md starts a word but leaves
    // no e for "me". Reuse this buffer for the final forward choices.
    let mut indices = Vec::with_capacity(query_chars.len());
    let mut before = candidate_chars.len();
    for &wanted in query_chars.iter().rev() {
        let key = match_key(wanted);
        before = candidate_chars[..before]
            .iter()
            .rposition(|&c| match_key(c) == key)?;
        indices.push(before);
    }
    indices.reverse();

    // Keep boundary positions in reverse order. Every position is pushed
    // and popped at most once, even on a long path of repeated letters.
    let mut boundaries = HashMap::<char, Vec<usize>>::new();
    for (i, pair) in candidate_chars.windows(2).enumerate().rev() {
        if word_separator(pair[0]) {
            boundaries
                .entry(match_key(pair[1]))
                .or_default()
                .push(i + 1);
        }
    }
    let mut score: i64 = 0;
    let mut search_from = 0usize;
    let mut previous: Option<usize> = None;
    for (wanted, last) in query_chars.iter().zip(&mut indices) {
        let key = match_key(*wanted);
        let first = search_from
            + candidate_chars[search_from..=*last]
                .iter()
                .position(|&c| match_key(c) == key)?;
        let mut index = first;
        // Keep direct continuations. Across a gap prefer the earliest
        // matching boundary that still leaves a complete suffix.
        if first != search_from {
            if let Some(positions) = boundaries.get_mut(&key) {
                while positions.last().is_some_and(|&p| p < first) {
                    positions.pop();
                }
                if let Some(&p) = positions.last().filter(|&&p| p <= *last) {
                    index = p;
                }
            }
        }
        *last = index;
        score += 10;
        if *wanted == candidate_chars[index] {
            score += 2;
        }
        if index == 0 {
            score += 30;
        } else {
            let previous_char = candidate_chars[index - 1];
            if word_separator(previous_char) {
                score += 14;
            }
        }
        if let Some(previous) = previous {
            let gap = index.saturating_sub(previous + 1);
            if gap == 0 {
                score += 22;
            } else {
                score -= i64::try_from(gap).unwrap_or(i64::MAX).min(20);
            }
        }
        previous = Some(index);
        search_from = index + 1;
    }
    Some(FuzzyMatch { score, indices })
}

/// Filter and rank workspace files for an `@file` query.
///
/// An empty query keeps the configured file order and returns the first
/// `limit` entries. Non-empty queries are fuzzy-matched and sorted by score
/// (descending), then shorter path first, then lexical order for determinism.
pub fn filter_files(files: &[String], query: &str, limit: usize) -> Vec<FileMatch> {
    filter_paths(files.iter(), query, limit)
}

pub(super) fn filter_mentions(
    files: &[String],
    query: &str,
    limit: usize,
    ranged: bool,
    folder: Option<&str>,
) -> Vec<FileMatch> {
    let filtered = files.iter().filter(|path| {
        if folder.is_some_and(|prefix| !path.starts_with(prefix)) || ranged && path.ends_with('/') {
            return false;
        }
        if !query.ends_with('/') {
            return true;
        }
        // Only offer immediate children after expanding an exact folder.
        !ranged
            && path.strip_prefix(query).is_some_and(|child| {
                !child.is_empty() && !child.trim_end_matches('/').contains('/')
            })
    });
    filter_paths(filtered, query, limit)
}

fn filter_paths<'a>(
    files: impl Iterator<Item = &'a String>,
    query: &str,
    limit: usize,
) -> Vec<FileMatch> {
    if limit == 0 {
        return Vec::new();
    }
    if query.is_empty() {
        return files
            .take(limit)
            .map(|path| FileMatch {
                path: path.clone(),
                score: 0,
                indices: Vec::new(),
            })
            .collect();
    }
    let chars: Vec<char> = query.chars().collect();
    let mut matches: Vec<FileMatch> = files
        .filter_map(|path| {
            fuzzy_chars(&chars, path).map(|matched| FileMatch {
                path: path.clone(),
                score: matched.score,
                indices: matched.indices,
            })
        })
        .collect();
    rank_files(&mut matches, limit);
    matches
}

fn rank_files(matches: &mut Vec<FileMatch>, limit: usize) {
    matches.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| left.path.len().cmp(&right.path.len()))
            .then_with(|| left.path.cmp(&right.path))
    });
    matches.truncate(limit);
}

/// Filter slash commands by the text typed after `/`.
///
/// Returns indices into `commands`. An empty query returns every command in
/// palette order; a non-empty query fuzzy-matches the command name (and falls
/// back to a case-insensitive description substring match) sorted by quality.
pub fn filter_slash_commands(commands: &[SlashCommand], query: &str) -> Vec<usize> {
    filter_slash_by(commands, query, |command| {
        std::borrow::Cow::Borrowed(&command.description)
    })
}

/// Keep the matching order shared even when a terminal is using a local keymap.
pub(super) fn filter_slash_by<'a>(
    commands: &'a [SlashCommand],
    query: &str,
    description: impl Fn(&'a SlashCommand) -> std::borrow::Cow<'a, str>,
) -> Vec<usize> {
    if query.is_empty() {
        return (0..commands.len()).collect();
    }
    let needle = query.to_ascii_lowercase();
    let mut ranked: Vec<(usize, i64)> = Vec::new();
    for (index, command) in commands.iter().enumerate() {
        // An exact custom command such as /q must win over a longer built-in
        // prefix such as /queue even when the fuzzy scores are identical.
        if command.name.eq_ignore_ascii_case(query)
            || (matches!(
                command.kind,
                SlashCommandKind::Builtin(BuiltinCommand::Aside)
            ) && query.eq_ignore_ascii_case("side"))
        {
            ranked.push((index, i64::MAX));
        } else if let Some(matched) = fuzzy_match(query, &command.name) {
            ranked.push((index, matched.score));
        } else if description(command).to_ascii_lowercase().contains(&needle) {
            ranked.push((index, 0));
        }
    }
    ranked.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    ranked.into_iter().map(|(index, _)| index).collect()
}

/// Return up to `limit` workspace files as normalized (`/`) relative paths,
/// spread across the directory tree for `@file` completion.
///
/// The walk is bounded: at most [`MAX_WORKSPACE_CANDIDATES`] candidate paths
/// are collected within a bounded per-worker time budget using
/// the parallel `ignore` walker, so a monorepo with tens of thousands of files
/// costs a few milliseconds instead of a full-tree sort. Selection is then
/// round-robin across the directory tree: root files first, then one file from
/// each top-level directory, then one from each nested directory, and so on.
/// That keeps `crates/...`, `src/...`, `docs/...` and `tests/...` reachable
/// instead of selecting only the alphabetically-first directory (the old
/// `sort()` + `truncate(limit)` behaviour, which starved every other folder on
/// a 10k-file monorepo). The selected paths are then sorted, preserving the
/// historical "sorted list" contract callers and tests rely on.
///
/// Hidden files, `.gitignore`/`.git/info/exclude`/global ignore rules are
/// honoured (`require_git(false)` keeps `.gitignore` working in non-Git
/// folders too). Walk errors are logged at debug level and skipped; listing
/// never fails or panics. For a workspace that fits within the candidate
/// budget the result is deterministic; for larger workspaces the candidate
/// pool is whichever paths the bounded walk saw first (still spread across
/// directories by the selection).
pub fn list_workspace_files(root: &Path, limit: usize) -> Vec<String> {
    if limit == 0 {
        return Vec::new();
    }
    let candidates = collect_workspace_candidates(
        root,
        MAX_WORKSPACE_CANDIDATES,
        WORKSPACE_WALK_TIME_BUDGET,
        Some(WORKSPACE_BUCKET_QUOTA),
    );
    let mut selected = select_directory_diverse(candidates, limit);
    selected.sort();
    selected
}

/// Search the workspace for `query` and return the best `limit` fuzzy matches.
///
/// This is the server-side counterpart to [`list_workspace_files`] followed by
/// [`filter_files`]: a host can answer an `@` query directly instead of
/// shipping the whole index to the UI and filtering there. The walk uses a
/// larger candidate budget than the menu index so rare deep paths are found on
/// big repositories; ranking is exactly [`filter_files`]'s (same fuzzy scorer
/// and tie-breaks). A `limit` of zero or an empty workspace yields no matches.
pub fn search_workspace_files(root: &Path, query: &str, limit: usize) -> Vec<FileMatch> {
    if limit == 0 {
        return Vec::new();
    }
    let candidates =
        collect_workspace_candidates(root, MAX_SEARCH_CANDIDATES, SEARCH_WALK_TIME_BUDGET, None);
    filter_files(&candidates, query, limit)
}

/// Bounded initial tree inventory. Preserve a walk deadline as well as
/// the result cap so slow workspaces still offer direct folder browsing.
pub fn workspace_tree_paths(root: &Path, limit: usize) -> (Vec<String>, bool) {
    if limit == 0 {
        return (Vec::new(), false);
    }
    let (mut paths, partial) = collect_flat_candidates(
        root,
        MAX_SEARCH_CANDIDATES,
        SEARCH_WALK_TIME_BUDGET,
        None,
        None,
        None,
        None,
    );
    let truncated = partial || paths.len() >= limit;
    paths.truncate(limit);
    (paths, truncated)
}

/// Cancellable Quick Open search for the desktop. Preserve the standard
/// directory-diverse listing and rank matching files in bounded batches.
/// No partially ranked results are returned after cancellation.
pub fn workspace_file_paths(
    root: &Path,
    query: &str,
    limit: usize,
    cancelled: &AtomicBool,
) -> Vec<String> {
    let stopped = || cancelled.load(Ordering::Acquire);
    if limit == 0 || stopped() {
        return Vec::new();
    }
    if query.is_empty() {
        let items = collect_bucketed_candidates(
            root,
            MAX_WORKSPACE_CANDIDATES,
            WORKSPACE_BUCKET_QUOTA,
            WORKSPACE_WALK_TIME_BUDGET,
            None,
            Some(cancelled),
        );
        if stopped() {
            return Vec::new();
        }
        let mut selected = select_directory_diverse(items, limit);
        selected.sort();
        return if stopped() { Vec::new() } else { selected };
    }
    let (items, _) = collect_flat_candidates(
        root,
        MAX_SEARCH_CANDIDATES,
        SEARCH_WALK_TIME_BUDGET,
        None,
        None,
        None,
        Some(cancelled),
    );
    let mut best = Vec::new();
    for chunk in items.chunks(256) {
        if stopped() {
            return Vec::new();
        }
        best.extend(filter_files(chunk, query, limit));
        rank_files(&mut best, limit);
    }
    if stopped() {
        return Vec::new();
    }
    best.into_iter().map(|entry| entry.path).collect()
}

/// The terminal's cached suggestions are scoped to the selected agent.
/// The public desktop listing still applies its own host checks.
pub(super) fn initial_files(access: &Access) -> Vec<String> {
    let root = &access.ctx.workspace_root;
    if !access.directory(root) {
        return Vec::new();
    }
    let candidates = collect_bucketed_candidates(
        root,
        MAX_WORKSPACE_CANDIDATES,
        WORKSPACE_BUCKET_QUOTA,
        WORKSPACE_WALK_TIME_BUDGET,
        Some(access),
        None,
    );
    let mut files = select_directory_diverse(candidates, MAX_WORKSPACE_FILES);
    files.retain(|path| access.entry(path));
    files.sort();
    files
}

/// Return real, visible directory names only. Use the same limits, policy,
/// and cancellation path as metadata-only file completions.
pub(super) fn directory_candidates(
    access: &Access,
    parent: &Path,
    recent: &[PathBuf],
) -> (Vec<String>, bool) {
    let root = &access.ctx.workspace_root;
    if !access.directory(root) || !access.directory(parent) {
        return (Vec::new(), false);
    }
    collect_flat_candidates(
        root,
        MAX_SEARCH_CANDIDATES,
        SEARCH_WALK_TIME_BUDGET,
        Some(access),
        None,
        Some((parent, recent)),
        None,
    )
}

#[cfg(test)]
pub(super) fn search_files(
    access: &Access,
    query: &str,
    folder: Option<&str>,
    seeds: &[String],
) -> (Vec<String>, bool) {
    search_files_with_range(access, query, folder, seeds, None, || None)
}

/// A deep lookup uses the existing bounded index and fuzzy ordering. Keep
/// ranking cancellable and avoid materializing every match in a large tree.
/// Freeze the latest range only after the query-independent directory walk.
pub(super) fn search_files_with_range(
    access: &Access,
    query: &str,
    folder: Option<&str>,
    seeds: &[String],
    directory_operand: Option<usize>,
    finish_range: impl FnOnce() -> Option<String>,
) -> (Vec<String>, bool) {
    const CHECKS: usize = 512;
    let root = &access.ctx.workspace_root;
    if !access.directory(root) {
        return (Vec::new(), false);
    }
    let (mut candidates, mut partial) = collect_flat_candidates(
        root,
        MAX_SEARCH_CANDIDATES,
        SEARCH_WALK_TIME_BUDGET,
        Some(access),
        if query.ends_with('/') {
            Some((query, true))
        } else {
            folder.map(|path| (path, false))
        },
        None,
        None,
    );
    let latest = finish_range();
    let query = latest.as_deref().unwrap_or(query);
    let (base, ranged) = super::file_search::mention_query(query);
    // Filtering after the per-chunk rank or menu limit could leave every
    // visible row occupied by a file the command cannot accept.
    if let Some(start) = directory_operand {
        if ranged {
            return (Vec::new(), false);
        }
        candidates.retain(|path| path.ends_with('/') && super::excerpt::fits_operand(start, path));
    }
    let mut best = Vec::new();
    let mut files = Vec::new();
    if ranged && candidates.iter().any(|path| path == query) && access.file(query) {
        files.push(query.to_owned());
    }
    if (!ranged || !base.ends_with('/'))
        && candidates.iter().any(|path| path == base)
        && access.entry(base)
    {
        files.push(base.to_owned());
    }
    for chunk in candidates.chunks(256) {
        if access.cancelled() {
            return (Vec::new(), false);
        }
        best.extend(filter_mentions(chunk, base, CHECKS, ranged, folder));
        if best.len() > CHECKS {
            rank_files(&mut best, CHECKS);
            partial = true;
        }
    }
    rank_files(&mut best, CHECKS);
    for row in best {
        if access.cancelled() {
            return (Vec::new(), false);
        }
        if files.contains(&row.path) || !access.entry(&row.path) {
            continue;
        }
        files.push(row.path);
        if files.len() >= MAX_COMPLETION_ITEMS {
            break;
        }
    }
    // A pending user selection can point beyond the top ten. Only
    // carry forward seeds actually observed on this ignored-aware walk.
    // The UI still checks policy, ownership and credentials before paint.
    for seed in seeds.iter().take(MAX_COMPLETION_ITEMS) {
        if access.cancelled() {
            return (Vec::new(), false);
        }
        if !files.contains(seed) && candidates.contains(seed) && access.entry(seed) {
            files.push(seed.clone());
        }
    }
    (files, partial)
}

/// Verify the exact typed or selected path against *current* walk rules.
/// Only an explicit Enter/Tab launches this check, off the terminal thread.
/// Starting at the workspace (not the leaf) preserves ancestor ignore files.
pub(super) fn included_now(access: &Access, path: &str) -> bool {
    use ignore::WalkState::{Continue, Quit, Skip};
    let deadline = Instant::now() + METADATA_CHECK_BUDGET;
    if !access.entry(path) {
        return false;
    }
    let relative = path.strip_suffix('/').unwrap_or(path);
    let root = &access.ctx.workspace_root;
    let goal = root.join(relative);
    let found = AtomicBool::new(false);
    let mut builder = workspace_walk_builder(root);
    builder
        .threads(1)
        .max_depth(Some(relative.split('/').count()));
    builder.build_parallel().run(|| {
        let (found, goal) = (&found, &goal);
        let mut visited = 0;
        Box::new(move |entry| {
            visited += 1;
            if access.cancelled() || Instant::now() >= deadline || visited > MAX_SEARCH_CANDIDATES {
                return Quit;
            }
            let Ok(entry) = entry else {
                return Quit;
            };
            if !goal.starts_with(entry.path()) {
                return Skip;
            }
            if entry.error().is_some() {
                return Quit;
            }
            if entry.path() == goal {
                if completion_name(&entry, root, true).as_deref() == Some(path) {
                    found.store(true, Ordering::Relaxed);
                }
                return Quit;
            }
            if access.directory(entry.path()) {
                Continue
            } else {
                Quit
            }
        })
    });
    found.load(Ordering::Relaxed) && access.entry(path) && Instant::now() < deadline
}

/// Number of threads used for one workspace walk: a few workers keep the walk
/// short on big trees without paying the cost of a full CPU-sized pool for the
/// common small-workspace case.
fn workspace_walk_threads() -> usize {
    std::thread::available_parallelism()
        .map(|parallelism| parallelism.get().clamp(2, 8))
        .unwrap_or(4)
}

/// Build an `ignore` walker with the workspace listing's filter rules.
fn workspace_walk_builder(root: &Path) -> ignore::WalkBuilder {
    let mut builder = ignore::WalkBuilder::new(root);
    builder
        .hidden(true)
        .parents(true)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .ignore(true)
        .require_git(false)
        .follow_links(false);
    builder
}

/// A direct child name. No file body, native path, timestamp or file handle
/// crosses the picker boundary.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct WorkspaceChild {
    pub name: String,
    pub directory: bool,
}

/// The digest binds continuation pages to these exact visible names,
/// pinned ancestors and the observed directory version. It stays native.
pub struct DirectoryInventory {
    pub entries: Vec<WorkspaceChild>,
    pub revision: blake3::Hash,
}

fn browse_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !name.is_empty()
        && name.len() <= 1024
        && name.trim() == name
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !name.contains(['/', '\\', ':', '\u{fffd}'])
        && !name.chars().any(|ch| ch.is_control() ||
            matches!(ch, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}'))
        && !opencode_tools::path_guard::protected_component(name)
        && !matches!(stem.as_str(), "CONIN$" | "CONOUT$" | "COM¹" | "COM²" | "COM³" | "LPT¹" | "LPT²" | "LPT³")
}

fn browse_metadata(path: &Path) -> Option<std::fs::Metadata> {
    let meta = path.symlink_metadata().ok()?;
    if crate::local_context::is_link(&meta) || !(meta.is_file() || meta.is_dir()) {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        if meta.st_flags() & libc::UF_HIDDEN != 0 {
            return None;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM,
        };
        if meta.file_attributes() & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0 {
            return None;
        }
    }
    Some(meta)
}

/// Collect exactly one directory, not a sample from a recursive search.
/// Start the ignore walker at the workspace so ancestors can exclude the
/// requested directory. A failure never returns a partial or ambiguous page.
/// The policy predicate receives workspace-relative names, including the
/// requested ancestors before traversal. It must only veto, never prompt.
pub fn workspace_directory_entries(
    root: &Path,
    folder: &str,
    cancelled: &AtomicBool,
    allowed: impl Fn(&Path) -> bool,
) -> Option<DirectoryInventory> {
    use crate::worktrees::WorkspaceDirectory;

    let deadline = Instant::now() + Duration::from_secs(4);
    let interrupted = || cancelled.load(Ordering::Acquire) || Instant::now() >= deadline;
    if interrupted()
        || folder.len() > 4096
        || (!folder.is_empty()
            && (!folder.split('/').all(browse_name) || folder.split('/').count() >= 128))
    {
        return None;
    }
    // The wire format uses '/'. Join validated components natively even
    // when an alias filter also checks a Windows verbatim prefix.
    let relative: PathBuf = folder.split('/').collect();
    #[cfg(windows)]
    opencode_tools::path_guard::validate_windows_input(&relative, root).ok()?;
    for parent in relative.ancestors() {
        if !allowed(parent) {
            return None;
        }
    }
    let target = root.join(&relative);
    let checked = target.clone();
    let mut walk = workspace_walk_builder(root);
    walk.max_depth(Some(relative.components().count() + 1))
        .filter_entry(move |entry| {
            entry.path().parent() == Some(&checked)
                || (checked.starts_with(entry.path())
                    && browse_metadata(entry.path()).is_some_and(|m| m.is_dir()))
        });
    let mut pins = Vec::new();
    let mut revision = blake3::Hasher::new();
    revision.update(folder.as_bytes());
    revision.update(&[0]);
    let mut remaining = MAX_SEARCH_CANDIDATES;
    let mut found = false;
    let mut entries = Vec::new();
    for item in walk.build() {
        let entry = item.ok()?;
        if interrupted() || entry.error().is_some() {
            return None;
        }
        let path = entry.path();
        if target.starts_with(path) {
            if !browse_metadata(path)?.is_dir() {
                return None;
            }
            let pin = WorkspaceDirectory::open(path).ok()?;
            let (volume, index) = pin.identity();
            revision.update(&volume.to_le_bytes());
            revision.update(&index.to_le_bytes());
            let modified = path.symlink_metadata().ok()?.modified().ok()?;
            if path == target {
                revision.update(
                    &modified
                        .duration_since(std::time::UNIX_EPOCH)
                        .ok()?
                        .as_nanos()
                        .to_le_bytes(),
                );
            }
            pins.push((pin, path.to_owned(), modified));
            // Count raw entries *before* advancing the walker. A sea of
            // hidden or ignored entries cannot evade the scan budget.
            for candidate in std::fs::read_dir(path).ok()? {
                if interrupted() || candidate.is_err() {
                    return None;
                }
                remaining = remaining.checked_sub(1)?;
            }
            found = path == target;
            continue;
        }
        if !found || path.parent() != Some(&target) || entries.len() >= MAX_SEARCH_CANDIDATES {
            return None;
        }
        let Some(name) = entry.file_name().to_str().filter(|name| browse_name(name)) else {
            continue;
        };
        let child = path.strip_prefix(root).ok()?;
        if child.as_os_str().len() > 4096 || !allowed(child) {
            continue;
        }
        let Some(meta) = browse_metadata(path) else {
            continue;
        };
        entries.push(WorkspaceChild {
            name: name.to_owned(),
            directory: meta.is_dir(),
        });
    }
    if !found || interrupted() {
        return None;
    }
    entries.sort_by_cached_key(|entry| {
        (
            !entry.directory,
            entry.name.to_lowercase(),
            entry.name.clone(),
        )
    });
    if entries.windows(2).any(|pair| pair[0].name == pair[1].name)
        || !pins.iter().all(|(pin, dir, modified)| {
            pin.is_current()
                && dir
                    .symlink_metadata()
                    .and_then(|m| m.modified())
                    .is_ok_and(|current| current == *modified)
        })
        || interrupted()
    {
        return None;
    }
    for child in &entries {
        revision.update(&[u8::from(child.directory)]);
        revision.update(child.name.as_bytes());
        revision.update(&[0]);
    }
    (!interrupted()).then(|| DirectoryInventory {
        entries,
        revision: revision.finalize(),
    })
}

/// A folder preview needs the complete set of visible names, without the
/// fuzzy matcher's sample or truncation. Start at the workspace for parent
/// exclusions, visit just the path to the folder and stop at its children.
/// The caller bounds raw directory sizes *before* filtering takes place.
pub(super) fn context_children(
    root: &Path,
    folder: &Path,
    deadline: Instant,
    cancelled: impl Fn() -> bool,
) -> Option<std::collections::HashSet<std::ffi::OsString>> {
    let depth = folder.strip_prefix(root).ok()?.components().count();
    let target = folder.to_owned();
    let mut walk = workspace_walk_builder(root);
    walk.max_depth(Some(depth + 1)).filter_entry(move |entry| {
        target.starts_with(entry.path()) || entry.path().parent() == Some(&target)
    });
    let mut found = false;
    let mut visible = std::collections::HashSet::new();
    for item in walk.build() {
        let entry = item.ok()?;
        if cancelled() || Instant::now() >= deadline || entry.error().is_some() {
            return None;
        }
        if entry.path() == folder {
            found = entry.file_type().is_some_and(|kind| kind.is_dir());
        } else if entry.path().parent() == Some(folder) {
            if !found || visible.len() >= crate::local_context::MAX_SCANNED {
                return None;
            }
            visible.insert(entry.file_name().to_owned());
        }
    }
    (found && !cancelled() && Instant::now() < deadline).then_some(visible)
}

/// Collect up to `budget` workspace-relative file paths, stopping as soon as
/// the candidate or time budget is hit.
///
/// Two modes:
///
/// * `bucket_quota = Some(quota)` — the menu index. Top-level directories are
///   enumerated first (honouring hidden/ignore rules) and then walked in
///   parallel, one worker per directory. Every kept bucket holds at most
///   `quota` files (the lexicographically smallest ones), so a huge folder can
///   neither swallow the candidate budget nor starve the other top-level
///   directories, and the result does not depend on worker scheduling. A
///   workspace whose files all fit within the time budget is deterministic; a
///   very large one stops at the budget with whatever its workers saw first
///   (still spread across directories).
/// * `bucket_quota = None` — a flat bounded walk over the whole tree used by
///   [`search_workspace_files`], where a rarely matching deep path matters
///   more than directory balance.
///
/// Walk errors are logged at debug level and skipped. Ordered selection is
/// [`select_directory_diverse`]'s job for the menu and [`filter_files`]'s for
/// search.
fn collect_workspace_candidates(
    root: &Path,
    budget: usize,
    time_budget: Duration,
    bucket_quota: Option<usize>,
) -> Vec<String> {
    if budget == 0 {
        return Vec::new();
    }
    match bucket_quota {
        Some(quota) => collect_bucketed_candidates(root, budget, quota, time_budget, None, None),
        None => collect_flat_candidates(root, budget, time_budget, None, None, None, None).0,
    }
}

/// Never index a lossy spelling as another real file. In particular, a
/// literal Unix backslash is not a path separator.
fn indexed_name(relative: &Path) -> String {
    if relative
        .to_str()
        .is_none_or(|raw| raw.chars().any(char::is_control) || (cfg!(unix) && raw.contains('\\')))
    {
        return String::new();
    }
    opencode_core::normalize_path(relative)
}

/// Keep the public file-only listings unchanged. The guarded terminal
/// walks real directories, including those without any visible files.
fn completion_name(entry: &ignore::DirEntry, root: &Path, guarded: bool) -> Option<String> {
    let kind = entry.file_type()?;
    if !(kind.is_file() || guarded && kind.is_dir()) {
        return None;
    }
    let mut name = indexed_name(entry.path().strip_prefix(root).ok()?);
    if name.is_empty() || guarded && !super::excerpt::valid_relative(&name) {
        return None;
    }
    if kind.is_dir() {
        name.push('/');
    }
    Some(name)
}

/// Enumerate the top-level files and directories of `root`, honouring the same
/// hidden/ignore rules as the full walk.
fn walk_top_level(
    root: &Path,
    access: Option<&Access>,
    cancelled: Option<&AtomicBool>,
) -> (Vec<String>, Vec<PathBuf>) {
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    let mut builder = workspace_walk_builder(root);
    builder.max_depth(Some(1));
    let limit = if access.is_some() {
        MAX_WORKSPACE_CANDIDATES + 1
    } else {
        MAX_SEARCH_CANDIDATES + 1
    };
    for entry in builder.build().take(limit) {
        if cancelled.is_some_and(|flag| flag.load(Ordering::Acquire))
            || access.is_some_and(Access::cancelled)
        {
            break;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                if access.is_none() {
                    tracing::debug!(%error, "skipping workspace entry for @file completion");
                }
                continue;
            }
        };
        if entry.depth() == 0 {
            continue;
        }
        let Ok(relative) = entry.path().strip_prefix(root) else {
            continue;
        };
        if entry.file_type().is_some_and(|kind| kind.is_dir()) {
            if access.is_none_or(|scope| scope.directory(entry.path())) {
                dirs.push(entry.path().to_path_buf());
            }
        } else if entry.file_type().is_some_and(|kind| kind.is_file()) {
            let normalized = indexed_name(relative);
            if !normalized.is_empty() {
                files.push(normalized);
            }
        }
    }
    (files, dirs)
}

/// Directory-fair candidate collection for the menu index: one walker per
/// top-level directory, run in parallel, with a per two-level bucket quota.
fn collect_bucketed_candidates(
    root: &Path,
    budget: usize,
    quota: usize,
    time_budget: Duration,
    access: Option<&Access>,
    cancelled: Option<&AtomicBool>,
) -> Vec<String> {
    let stopped = || {
        cancelled.is_some_and(|flag| flag.load(Ordering::Acquire))
            || access.is_some_and(Access::cancelled)
    };
    let (mut root_files, dirs) = walk_top_level(root, access, cancelled);
    if stopped() {
        return Vec::new();
    }
    root_files.sort();
    root_files.truncate(quota);
    let collected: Mutex<Vec<Vec<String>>> = Mutex::new(Vec::new());
    let total = AtomicUsize::new(root_files.len());
    let next_dir = AtomicUsize::new(0);
    let workers = dirs.len().min(workspace_walk_threads());
    if workers > 0 {
        std::thread::scope(|scope| {
            for _ in 0..workers {
                let dirs = &dirs;
                let collected = &collected;
                let total = &total;
                let next_dir = &next_dir;
                scope.spawn(move || {
                    // Start the budget when this worker actually runs. Starting
                    // it before thread scheduling let slow/loaded CI runners
                    // expire the budget before reading even a tiny workspace.
                    let mut deadline = WalkDeadline::new(Instant::now(), time_budget);
                    loop {
                        let index = next_dir.fetch_add(1, Ordering::Relaxed);
                        let Some(dir) = dirs.get(index) else {
                            break;
                        };
                        if stopped()
                            || total.load(Ordering::Relaxed) >= budget
                            || deadline.expired(Instant::now())
                        {
                            break;
                        }
                        let mut buckets: HashMap<String, Vec<String>> = HashMap::new();
                        let mut builder = workspace_walk_builder(dir);
                        if let Some(guard) = access.cloned() {
                            if !guard.directory(dir) {
                                continue;
                            }
                            builder.filter_entry(move |entry| {
                                !entry.file_type().is_some_and(|ty| ty.is_dir())
                                    || guard.directory(entry.path())
                            });
                        }
                        for entry in builder.build() {
                            if stopped()
                                || !deadline.visit()
                                || total.load(Ordering::Relaxed) >= budget
                            {
                                break;
                            }
                            let entry = match entry {
                                Ok(entry) => entry,
                                Err(error) => {
                                    if access.is_none() {
                                        tracing::debug!(
                                            %error,
                                            "skipping workspace entry for @file completion"
                                        );
                                    }
                                    continue;
                                }
                            };
                            let Some(normalized) = completion_name(&entry, root, access.is_some())
                            else {
                                continue;
                            };
                            if quota_insert(&mut buckets, normalized, quota) {
                                total.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        let merged: Vec<String> = buckets.into_values().flatten().collect();
                        if let Ok(mut guard) = collected.lock() {
                            guard.push(merged);
                        }
                    }
                });
            }
        });
    }
    let mut candidates = root_files;
    let mut merged = collected
        .into_inner()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for bucket_files in merged.drain(..) {
        candidates.extend(bucket_files);
    }
    candidates.truncate(budget);
    candidates
}

/// Flat bounded walk used by [`search_workspace_files`]: collect up to `budget`
/// paths from the whole tree (parallel `ignore` walker) until the budget or
/// deadline is reached.
fn collect_flat_candidates(
    root: &Path,
    budget: usize,
    time_budget: Duration,
    access: Option<&Access>,
    folder: Option<(&str, bool)>,
    directories: Option<(&Path, &[PathBuf])>,
    cancelled: Option<&AtomicBool>,
) -> (Vec<String>, bool) {
    let mut builder = workspace_walk_builder(root);
    let directory = if let Some((folder, direct)) = folder {
        // Walk from the workspace so ancestor ignore rules still apply.
        // Restrict recursion to the exact folder and its ancestors so a
        // dense adjacent project cannot spend the entire lookup budget.
        let Some(relative) = folder
            .strip_suffix('/')
            .filter(|path| super::excerpt::valid_relative(path))
        else {
            return (Vec::new(), false);
        };
        if direct {
            builder.max_depth(Some(relative.split('/').count() + 1));
        }
        Some(root.join(relative))
    } else {
        None
    };
    let threads = workspace_walk_threads();
    builder.threads(if access.is_some() {
        threads.min(4)
    } else {
        threads
    });
    let bytes = AtomicUsize::new(0);
    let total = &bytes;
    let candidates: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let shared_candidates = Arc::clone(&candidates);
    let shared_stop = Arc::clone(&stop);
    builder.build_parallel().run(move || {
        let candidates = Arc::clone(&shared_candidates);
        let stop = Arc::clone(&shared_stop);
        let directory = directory.clone();
        // Per-worker deadline: see collect_bucketed_candidates.
        let mut deadline = WalkDeadline::new(Instant::now(), time_budget);
        Box::new(move |entry| {
            if stop.load(Ordering::Relaxed)
                || cancelled.is_some_and(|flag| flag.load(Ordering::Acquire))
                || access.is_some_and(Access::cancelled)
                || !deadline.visit()
            {
                stop.store(true, Ordering::Relaxed);
                return ignore::WalkState::Quit;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    if access.is_none() {
                        tracing::debug!(%error, "skipping workspace entry for @file completion");
                    }
                    return ignore::WalkState::Continue;
                }
            };
            // /cd walks only ancestors of the requested folder or a
            // remembered destination. Start at the root so ignored parents
            // and denied directories cannot be bypassed by typing their names.
            let mut next = ignore::WalkState::Continue;
            if let Some((parent, recent)) = directories {
                let path = entry.path();
                if !entry.file_type().is_some_and(|kind| kind.is_dir()) {
                    return ignore::WalkState::Skip;
                }
                let descend = parent.starts_with(path)
                    || recent
                        .iter()
                        .any(|dir| dir != path && dir.starts_with(path));
                let include = path.parent() == Some(parent) || recent.iter().any(|dir| dir == path);
                if !descend && !include {
                    return ignore::WalkState::Skip;
                }
                if !descend {
                    next = ignore::WalkState::Skip;
                }
            }
            if directory.as_ref().is_some_and(|folder| {
                !entry.path().starts_with(folder) && !folder.starts_with(entry.path())
            }) {
                return ignore::WalkState::Skip;
            }
            if entry.file_type().is_some_and(|ty| ty.is_dir())
                && access.is_some_and(|guard| !guard.directory(entry.path()))
            {
                return ignore::WalkState::Skip;
            }
            let Some(normalized) = completion_name(&entry, root, access.is_some()) else {
                return ignore::WalkState::Continue;
            };
            if (access.is_some() || cancelled.is_some())
                && total.fetch_add(normalized.len(), Ordering::Relaxed) + normalized.len()
                    > 8 * 1024 * 1024
            {
                stop.store(true, Ordering::Relaxed);
                return ignore::WalkState::Quit;
            }
            let mut guard = candidates
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if guard.len() >= budget {
                stop.store(true, Ordering::Relaxed);
                return ignore::WalkState::Quit;
            }
            guard.push(normalized);
            if guard.len() >= budget {
                stop.store(true, Ordering::Relaxed);
                return ignore::WalkState::Quit;
            }
            next
        })
    });
    let mut guard = candidates
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    (std::mem::take(&mut *guard), stop.load(Ordering::Relaxed))
}

/// Directory tree used to order candidate paths round-robin by directory.
#[derive(Default)]
struct DirectoryTrie {
    /// Files directly inside this directory (full workspace-relative paths).
    files: Vec<String>,
    /// Child directories keyed by their name (sorted iteration order).
    children: BTreeMap<String, DirectoryTrie>,
}

impl DirectoryTrie {
    /// Insert one normalized workspace-relative path.
    fn insert(&mut self, path: &str) {
        self.insert_at(path, path);
    }

    fn insert_at(&mut self, full: &str, rest: &str) {
        match rest.split_once('/') {
            Some((directory, tail)) => {
                self.children
                    .entry(directory.to_owned())
                    .or_default()
                    .insert_at(full, tail);
            }
            None => self.files.push(full.to_owned()),
        }
    }

    /// Append paths in directory round-robin order: files directly in this
    /// directory (sorted), then one file from each child directory, then a
    /// second from each child, and so on. Every child sequence is itself in
    /// round-robin order, so deep directories are reached early.
    fn round_robin_into(&self, out: &mut Vec<String>) {
        let mut buckets: Vec<Vec<String>> = Vec::with_capacity(self.children.len() + 1);
        if !self.files.is_empty() {
            let mut files = self.files.clone();
            files.sort();
            buckets.push(files);
        }
        for child in self.children.values() {
            let mut child_paths = Vec::new();
            child.round_robin_into(&mut child_paths);
            if !child_paths.is_empty() {
                buckets.push(child_paths);
            }
        }
        let mut round = 0;
        loop {
            let mut emitted = false;
            for bucket in &buckets {
                if let Some(path) = bucket.get(round) {
                    out.push(path.clone());
                    emitted = true;
                }
            }
            if !emitted {
                break;
            }
            round += 1;
        }
    }
}

/// Turn a bounded candidate pool into a deterministic, directory-diverse
/// ordering and keep the first `limit` entries.
fn select_directory_diverse(candidates: Vec<String>, limit: usize) -> Vec<String> {
    if limit == 0 || candidates.is_empty() {
        return Vec::new();
    }
    let mut trie = DirectoryTrie::default();
    for candidate in &candidates {
        trie.insert(candidate);
    }
    let mut ordered = Vec::new();
    trie.round_robin_into(&mut ordered);
    ordered.truncate(limit);
    ordered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_match_accepts_subsequences_in_order_only() {
        let matched = fuzzy_match("main", "crates/tui/src/main.rs");
        assert!(matched.is_some(), "subsequence should match");
        let matched = fuzzy_match("tui", "crates/tui/src/tui.rs");
        assert!(matched.is_some());
        assert!(fuzzy_match("inam", "crates/tui/src/main.rs").is_none());
        assert!(fuzzy_match("", "anything").is_some());
    }

    #[test]
    fn fuzzy_boundaries_are_preferred_only_when_the_suffix_can_still_match() {
        for (query, path, indices) in [
            ("me", "docs/README.md", vec![9, 10]),
            ("pha", "src/alpha-parser.rs", vec![6, 7, 8]),
            ("me", "docs/README.me", vec![12, 13]),
            ("me", "me/me", vec![0, 1]),
            ("äpf", "箱/Äpfel.rs", vec![2, 3, 4]),
            ("ΔΟ", "src/δοκιμή.rs", vec![4, 5]),
            ("ß", "a/ẞ.txt", vec![2]),
        ] {
            assert_eq!(
                fuzzy_match(query, path).map(|m| m.indices),
                Some(indices),
                "{query} in {path}"
            );
        }
        assert!(fuzzy_match("ss", "ß").is_none());
        assert!(fuzzy_match("é", "e\u{301}").is_none());
        assert!(fuzzy_match("i", "İ").is_none());
        let paths = ["Ä.txt".to_owned(), "ä.txt".to_owned()];
        let hits = filter_files(&paths, "ä", 2);
        assert_eq!(hits[0].path, "ä.txt");
        assert_eq!(hits[1].path, "Ä.txt");
        assert!(hits[0].score > hits[1].score);
    }

    #[test]
    fn fuzzy_matches_every_short_subsequence_with_ordered_original_indices() {
        fn words(alphabet: &[char], length: usize) -> Vec<String> {
            let mut all = vec![String::new()];
            let mut begin = 0;
            for _ in 0..length {
                let end = all.len();
                for i in begin..end {
                    for c in alphabet {
                        all.push(format!("{}{c}", all[i]));
                    }
                }
                begin = end;
            }
            all
        }
        let needles = words(&['a', 'b', 'ä'], 3);
        for path in words(&['a', 'B', 'Ä', '/'], 5) {
            let chars: Vec<_> = path.chars().collect();
            for query in &needles {
                let mut scan = path.chars().flat_map(char::to_lowercase);
                let accepts = query.chars().all(|q| scan.any(|c| c == q));
                let hit = fuzzy_match(query, &path);
                assert_eq!(hit.is_some(), accepts, "{query} in {path}");
                if let Some(hit) = hit {
                    assert!(hit.indices.windows(2).all(|w| w[0] < w[1]));
                    assert_eq!(
                        hit.indices
                            .iter()
                            .flat_map(|&i| chars[i].to_lowercase())
                            .collect::<String>(),
                        *query
                    );
                    assert_eq!(fuzzy_match(query, &path), Some(hit));
                }
            }
        }
    }

    #[test]
    fn fuzzy_long_scattered_repetitions_do_not_rescan_the_suffix() {
        let count = 32_768;
        let path = format!("{}/a", "xa".repeat(2 * count));
        let hit = fuzzy_match(&"a".repeat(count), &path).unwrap();
        assert_eq!(hit.indices.len(), count);
        assert!(hit.indices[..count - 1]
            .iter()
            .copied()
            .eq((1..).step_by(2).take(count - 1)));
        assert_eq!(hit.indices[count - 1], path.len() - 1);
        assert!(fuzzy_match(&format!("{}z", "a".repeat(count)), &path).is_none());
    }

    #[test]
    fn fuzzy_scores_prefer_contiguous_and_path_boundary_hits() {
        let scattered = fuzzy_match("tui", "this/under/inside").map(|m| m.score);
        let contiguous = fuzzy_match("tui", "crates/tui/src/tui.rs").map(|m| m.score);
        let both = fuzzy_match("tui", "crates/tui/src/tui/main.rs").map(|m| m.score);
        assert!(both > scattered, "scattered score should be worse");
        assert!(contiguous > scattered, "contiguous score should be better");
        let direct = fuzzy_match("tui", "tui/main.rs").map(|m| m.score);
        let nested = fuzzy_match("tui", "crates/tui/main.rs").map(|m| m.score);
        assert!(direct > nested, "start-of-path bonus should win");
    }

    #[test]
    fn filter_files_ranks_and_limits() {
        let files: Vec<String> = [
            "crates/tui/src/tui.rs",
            "src/main.rs",
            "README.md",
            "crates/tui/src/main.rs",
            "crates/tui/src/render.rs",
        ]
        .iter()
        .map(|path| (*path).to_owned())
        .collect();
        let matches = filter_files(&files, "tui", 10);
        assert!(matches.iter().any(|m| m.path == "crates/tui/src/tui.rs"));
        assert!(matches.iter().all(|m| m.path.contains('t')));
        let main = filter_files(&files, "main", 2);
        assert_eq!(main.len(), 2);
        assert!(
            main.iter().any(|m| m.path == "src/main.rs"),
            "short path should rank first: {main:?}"
        );
        assert!(filter_files(&files, "zzzz", 10).is_empty());
        assert_eq!(filter_files(&files, "", 2).len(), 2);
        assert_eq!(filter_files(&files, "tui", 1).len(), 1);
        assert!(filter_files(&files, "tui", 0).is_empty());
    }

    #[test]
    fn fuzzy_match_indices_point_at_matched_chars() {
        let matched = fuzzy_match("tm", "tui/main.rs").expect("match");
        assert_eq!(matched.indices, vec![0, 4]);
        let matched = fuzzy_match("M", "main.rs").expect("case-insensitive match");
        assert_eq!(matched.indices, vec![0]);
    }

    #[test]
    fn builtin_palette_has_the_documented_commands_in_order() {
        let palette = builtin_commands();
        let names: Vec<&str> = palette
            .iter()
            .map(|command| command.name.as_str())
            .collect();
        assert_eq!(
            names,
            vec!["plan", "build", "compact", "undo", "redo", "clear", "model", "sessions"],
            "the shared desktop/CLI built-in inventory is unchanged by T98"
        );
        assert!(palette.iter().all(SlashCommand::is_builtin));
        assert!(
            !palette.iter().any(|command| command.name == "agent"),
            "the TUI-only /agent picker stays out of the shared menu"
        );
    }

    #[test]
    fn tui_palette_appends_the_agent_builtin_after_the_shared_eight() {
        let palette = tui_builtin_commands();
        let names: Vec<&str> = palette
            .iter()
            .map(|command| command.name.as_str())
            .collect();
        assert_eq!(
            names,
            vec![
                "plan",
                "build",
                "compact",
                "undo",
                "redo",
                "clear",
                "model",
                "sessions",
                "agent",
                "attach",
                "detach",
                "fork",
                "timeline",
                "find",
                "rename",
                "parent",
                "help",
                "cd",
                "variants",
                "status",
                "exit",
                "copy",
                "skills",
                "editor",
                "child",
                "view",
                "open",
                "worktrees",
                "reload",
                "fast",
                "tabs",
                "queue",
                "media",
                "diagnostics",
                "export",
                "stats",
                "lineage",
                "debug",
                "move",
                "mcps",
                "connect",
                "secret",
                "paste-image",
                "jobs",
                "workers",
                "diff",
                "todos",
                "handoffs",
                "btw",
                "goal",
                "context",
                "reference",
                "init",
                "approvals",
                "update",
                "highlights",
                "terminal"
            ]
        );
        assert!(palette.iter().all(SlashCommand::is_builtin));
        let agent = &palette[8];
        assert_eq!(agent.kind, SlashCommandKind::Builtin(BuiltinCommand::Agent));
        assert_eq!(agent.description, "Switch the active primary agent (T98)");
        assert_eq!(agent.overrides_summary(), None);
    }

    #[test]
    fn slash_filter_finds_names_and_descriptions() {
        let palette = tui_builtin_commands();
        let plan = filter_slash_commands(&palette, "pl");
        assert_eq!(plan.first().copied(), Some(0));
        assert!(filter_slash_commands(&palette, "zzz").is_empty());
        let session = filter_slash_commands(&palette, "session");
        assert!(session.contains(&7));
        let model = filter_slash_commands(&palette, "model");
        assert!(model.contains(&6));
        let redo = filter_slash_commands(&palette, "redo");
        assert!(redo.contains(&4));
        let agent = filter_slash_commands(&palette, "agent");
        assert_eq!(agent, vec![8]);
        assert_eq!(filter_slash_commands(&palette, "").len(), 57);
        assert_eq!(
            filter_slash_commands(&palette, "terminal").first(),
            Some(&56)
        );
        assert_eq!(
            palette[56].kind,
            SlashCommandKind::Builtin(BuiltinCommand::Terminal)
        );
        assert!(builtin_commands().iter().all(|cmd| cmd.name != "terminal"));
        assert_eq!(
            filter_slash_commands(&palette, "highlights").first(),
            Some(&55)
        );
        assert_eq!(
            palette[55].kind,
            SlashCommandKind::Builtin(BuiltinCommand::Highlights)
        );
        assert!(builtin_commands()
            .iter()
            .all(|cmd| cmd.name != "highlights"));
        assert_eq!(filter_slash_commands(&palette, "update").first(), Some(&54));
        assert_eq!(
            palette[54].kind,
            SlashCommandKind::Builtin(BuiltinCommand::Update)
        );
        assert!(builtin_commands().iter().all(|cmd| cmd.name != "update"));
        assert_eq!(
            filter_slash_commands(&palette, "approvals").first(),
            Some(&53)
        );
        assert_eq!(filter_slash_commands(&palette, "init").first(), Some(&52));
        assert_eq!(
            filter_slash_commands(&palette, "reference").first(),
            Some(&51)
        );
        assert_eq!(
            filter_slash_commands(&palette, "context").first(),
            Some(&50)
        );
        assert_eq!(filter_slash_commands(&palette, "todos").first(), Some(&46));
        assert_eq!(
            filter_slash_commands(&palette, "handoffs").first(),
            Some(&47)
        );
        assert_eq!(filter_slash_commands(&palette, "btw").first(), Some(&48));
        assert_eq!(filter_slash_commands(&palette, "side").first(), Some(&48));
        assert_eq!(filter_slash_commands(&palette, "goal").first(), Some(&49));
        assert_eq!(filter_slash_commands(&palette, "diff").first(), Some(&45));
        assert_eq!(
            filter_slash_commands(&palette, "workers").first(),
            Some(&44)
        );
        assert_eq!(filter_slash_commands(&palette, "jobs").first(), Some(&43));
        assert_eq!(filter_slash_commands(&palette, "mcps").first(), Some(&39));
        assert_eq!(filter_slash_commands(&palette, "debug").first(), Some(&37));
        assert_eq!(
            filter_slash_commands(&palette, "lineage").first(),
            Some(&36)
        );
        assert_eq!(filter_slash_commands(&palette, "stats").first(), Some(&35));
        assert_eq!(filter_slash_commands(&palette, "export").first(), Some(&34));
        assert_eq!(
            filter_slash_commands(&palette, "diagnostics").first(),
            Some(&33)
        );
        assert_eq!(filter_slash_commands(&palette, "media").first(), Some(&32));
        assert_eq!(filter_slash_commands(&palette, "queue").first(), Some(&31));
        assert_eq!(filter_slash_commands(&palette, "tabs").first(), Some(&30));
        assert_eq!(filter_slash_commands(&palette, "fast").first(), Some(&29));
        assert_eq!(filter_slash_commands(&palette, "open").first(), Some(&26));
        assert_eq!(
            filter_slash_commands(&palette, "worktrees").first(),
            Some(&27)
        );
        assert_eq!(filter_slash_commands(&palette, "reload").first(), Some(&28));
        assert_eq!(filter_slash_commands(&palette, "view").first(), Some(&25));
        assert_eq!(filter_slash_commands(&palette, "child").first(), Some(&24));
        assert!(
            filter_slash_commands(&builtin_commands(), "agent").is_empty(),
            "the shared menu has no /agent row"
        );
    }

    #[test]
    fn custom_commands_are_appended_and_templates_kept() {
        let definition = CommandDefinition {
            name: "review".to_owned(),
            description: Some("Review the pending diff".to_owned()),
            argument_hint: Some("<focus>".to_owned()),
            agent: Some("reviewer2".to_owned()),
            model: Some("muse-ember-1.1".to_owned()),
            subtask: true,
            body: "Review this diff carefully: $ARGUMENTS".to_owned(),
            path: std::path::PathBuf::from("/tmp/review.md"),
            scope: opencode_integrations::config::ConfigScope::Project,
        };
        let mut map = BTreeMap::new();
        map.insert(definition.name.clone(), definition);
        let palette = collect_tui_commands(&map);
        let builtins = tui_builtin_commands();
        assert_eq!(palette.len(), builtins.len() + 1);
        assert_eq!(&palette[..builtins.len()], builtins.as_slice());
        assert_eq!(
            palette[21].kind,
            SlashCommandKind::Builtin(BuiltinCommand::Copy)
        );
        assert_eq!(
            palette[11].kind,
            SlashCommandKind::Builtin(BuiltinCommand::Fork)
        );
        let custom = palette.last().expect("custom command");
        assert_eq!(custom.name, "review");
        assert_eq!(custom.description, "Review the pending diff");
        assert_eq!(custom.hint.as_deref(), Some("<focus>"));
        assert_eq!(
            custom.template.as_deref(),
            Some("Review this diff carefully: $ARGUMENTS")
        );
        // T91/T98: execution fields are carried through the palette entry and
        // summarized as execution hints.
        assert_eq!(custom.agent.as_deref(), Some("reviewer2"));
        assert_eq!(custom.model.as_deref(), Some("muse-ember-1.1"));
        assert!(custom.subtask);
        assert!(!custom.is_builtin());
        assert_eq!(
            custom.overrides_summary().as_deref(),
            Some("agent: reviewer2 · model: muse-ember-1.1 · subtask")
        );
        assert_eq!(
            SlashCommand::builtin(BuiltinCommand::Agent).overrides_summary(),
            None
        );
        assert_eq!(
            SlashCommand::custom("plain", "Plain", "Body").overrides_summary(),
            None
        );
    }

    #[test]
    fn t98_builtin_names_win_over_colliding_custom_command_files() {
        let mut map = BTreeMap::new();
        for name in ["agent", "review"] {
            map.insert(
                name.to_owned(),
                CommandDefinition {
                    name: name.to_owned(),
                    description: Some(format!("custom {name}")),
                    argument_hint: None,
                    agent: None,
                    model: None,
                    subtask: false,
                    body: format!("{name} body"),
                    path: std::path::PathBuf::from(format!("/tmp/{name}.md")),
                    scope: opencode_integrations::config::ConfigScope::Project,
                },
            );
        }
        let palette = collect_tui_commands(&map);
        let agent_rows: Vec<_> = palette.iter().filter(|c| c.name == "agent").collect();
        assert_eq!(agent_rows.len(), 1, "one unambiguous /agent row");
        assert!(agent_rows[0].is_builtin());
        let review_rows: Vec<_> = palette.iter().filter(|c| c.name == "review").collect();
        assert_eq!(review_rows.len(), 1);
        assert!(!review_rows[0].is_builtin());
        // The shared desktop/CLI command list still passes hand-written files
        // through unchanged (a legacy `agent.md` stays a custom row there).
        let shared = collect_commands(&map);
        let shared_agent: Vec<_> = shared.iter().filter(|c| c.name == "agent").collect();
        assert_eq!(shared_agent.len(), 1);
        assert!(!shared_agent[0].is_builtin());
        assert_eq!(shared.len(), 10, "eight shared built-ins + two custom rows");
    }

    #[test]
    fn workspace_directory_honors_ancestors_ignores_visibility_and_links() {
        let temp = tempfile::tempdir().expect("tree");
        let root = crate::runtime::canonicalize_workspace(temp.path()).expect("canonical root");
        for folder in [
            "src/views/sub",
            "src/ignored",
            "private",
            ".hidden",
            "node_modules",
            "build",
        ] {
            std::fs::create_dir_all(root.join(folder)).expect("folder");
        }
        std::fs::create_dir_all(root.join(".git/info")).expect("git exclude directory");
        std::fs::create_dir(root.join("excluded")).expect("excluded");
        std::fs::write(root.join(".git/info/exclude"), "/excluded/\n").expect("exclude");
        std::fs::write(root.join(".gitignore"), "src/ignored/\nsrc/views/skip*\n").expect("ignore");
        std::fs::write(root.join(".ignore"), "build/\n").expect("ignore");
        std::fs::write(root.join("src/.ignore"), "views/no.rs\n").expect("ignore");
        for name in [
            "A.rs",
            "z.rs",
            "skip.rs",
            "no.rs",
            "veto.rs",
            ".hidden",
            "auth.json",
        ] {
            std::fs::write(root.join("src/views").join(name), "").expect("file");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("src/views"), root.join("alias")).expect("link");
            std::os::unix::fs::symlink(temp.path(), root.join("src/views/loop")).expect("link");
        }
        let cancelled = AtomicBool::new(false);
        let collect = |folder: &str| {
            workspace_directory_entries(&root, folder, &cancelled, |path| {
                #[cfg(windows)]
                assert!(
                    !path.as_os_str().to_string_lossy().contains('/'),
                    "native relative names only"
                );
                !path.starts_with("private") && !path.ends_with("veto.rs")
            })
            .map(|listing| {
                listing
                    .entries
                    .into_iter()
                    .map(|child| (child.name, child.directory))
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(collect(""), Some(vec![("src".into(), true)]));
        assert_eq!(
            collect("src/views"),
            Some(vec![
                ("sub".into(), true),
                ("A.rs".into(), false),
                ("z.rs".into(), false)
            ])
        );
        assert_eq!(collect("src/views/sub"), Some(Vec::new()));
        for folder in [
            "src/ignored",
            "excluded",
            "alias",
            "private",
            ".hidden",
            "build",
            "node_modules",
            "src/../build",
            "/",
            "src/",
            "src//views",
            "src/views/A.rs",
            r"src\views",
            r"C:\src",
            "C:src",
            "Secret",
            "CON",
            "LPT².txt",
        ] {
            assert_eq!(collect(folder), None, "{folder}");
        }
        cancelled.store(true, Ordering::Release);
        assert_eq!(collect("src/views"), None);
    }

    #[test]
    fn workspace_directory_cancellation_never_returns_a_partial_page() {
        let temp = tempfile::tempdir().expect("tree");
        let root = crate::runtime::canonicalize_workspace(temp.path()).expect("canonical root");
        std::fs::write(root.join("visible.rs"), "").expect("file");
        let cancelled = AtomicBool::new(false);
        let result = workspace_directory_entries(&root, "", &cancelled, |path| {
            if path.ends_with("visible.rs") {
                cancelled.store(true, Ordering::Release);
            }
            true
        });
        assert!(cancelled.load(Ordering::Acquire));
        assert!(result.is_none());
    }

    #[test]
    fn workspace_file_listing_respects_gitignore_and_limit() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path();
        std::fs::create_dir_all(root.join("src")).expect("mkdir src");
        std::fs::create_dir_all(root.join("target")).expect("mkdir target");
        std::fs::write(root.join("src/main.rs"), "fn main() {}").expect("write");
        std::fs::write(root.join("src/lib.rs"), "").expect("write");
        std::fs::write(root.join("README.md"), "").expect("write");
        std::fs::write(root.join("target/ignored.txt"), "").expect("write");
        std::fs::write(root.join(".gitignore"), "target/\n").expect("write gitignore");
        let files = list_workspace_files(root, MAX_WORKSPACE_FILES);
        assert!(files.contains(&"src/main.rs".to_owned()));
        assert!(files.contains(&"src/lib.rs".to_owned()));
        assert!(files.contains(&"README.md".to_owned()));
        assert!(!files.iter().any(|path| path.starts_with("target/")));
        assert!(!files.iter().any(|path| path.contains(".gitignore")));
        let limited = list_workspace_files(root, 1);
        assert_eq!(limited.len(), 1);
        assert!(list_workspace_files(root, 0).is_empty());
    }
    /// A miniature monorepo: one noisy directory with many alphabetically
    /// early files plus sparse files in the other top-level directories.
    fn monorepo_fixture() -> tempfile::TempDir {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path();
        let components = root.join("apps/desktop/src/components");
        std::fs::create_dir_all(&components).expect("mkdir components");
        for index in 0..80 {
            std::fs::write(components.join(format!("a_{index:03}.tsx")), "").expect("write app");
        }
        for (path, body) in [
            ("crates/tui/src/main.rs", "fn main() {}"),
            ("crates/tui/src/tui.rs", "pub fn tui() {}"),
            ("src/main.rs", "fn main() {}"),
            ("docs/guide.md", "# guide"),
            ("tests/foo.rs", "#[test] fn foo() {}"),
        ] {
            let target = root.join(path);
            std::fs::create_dir_all(target.parent().expect("parent")).expect("mkdir dir");
            std::fs::write(target, body).expect("write file");
        }
        let ignored = root.join("node_modules/pkg");
        std::fs::create_dir_all(&ignored).expect("mkdir ignored");
        for index in 0..20 {
            std::fs::write(ignored.join(format!("m_{index}.js")), "").expect("write ignored");
        }
        std::fs::write(root.join(".gitignore"), "node_modules/\n").expect("write gitignore");
        temp
    }

    #[test]
    fn workspace_listing_is_directory_diverse_not_an_alphabetical_prefix() {
        let temp = monorepo_fixture();
        let root = temp.path();
        let files = list_workspace_files(root, 12);
        assert_eq!(files.len(), 12);
        for prefix in ["apps/", "crates/tui/", "src/", "docs/", "tests/"] {
            assert!(
                files.iter().any(|path| path.starts_with(prefix)),
                "top-level directory `{prefix}` must be represented: {files:?}"
            );
        }
        assert!(
            !files.iter().all(|path| path.starts_with("apps/")),
            "the alphabetical apps/ prefix must not starve the rest: {files:?}"
        );
        assert!(
            filter_files(&files, "tui", 5)
                .iter()
                .any(|matched| matched.path == "crates/tui/src/tui.rs"),
            "a deep @tui query must match inside the listing: {files:?}"
        );
        assert!(!files.iter().any(|path| path.starts_with("node_modules/")));
        assert!(!files.iter().any(|path| path.contains(".gitignore")));
    }

    #[test]
    fn workspace_listing_is_unique_and_deterministic_for_small_workspaces() {
        let temp = monorepo_fixture();
        let root = temp.path();
        let first = list_workspace_files(root, MAX_WORKSPACE_FILES);
        let second = list_workspace_files(root, MAX_WORKSPACE_FILES);
        assert_eq!(
            first, second,
            "stable directory-diverse selection and ordering"
        );
        let mut unique = first.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), first.len(), "no duplicate paths: {first:?}");
        assert!(first.len() <= MAX_WORKSPACE_FILES);
    }

    #[test]
    fn slow_workspace_walk_can_finish_one_batch_but_never_exceed_the_hard_deadline() {
        let start = Instant::now();
        for budget in [WORKSPACE_WALK_TIME_BUDGET, SEARCH_WALK_TIME_BUDGET] {
            let mut clock = WalkDeadline::new(start, budget);
            assert!(!clock.expired(start + budget));
            clock.visited = WalkDeadline::INITIAL_BATCH - 1;
            assert!(!clock.expired(start + budget * 3));
            assert!(clock.expired(start + budget * 4));
            clock.visited += 1;
            assert!(!clock.expired(start + budget / 2));
            assert!(clock.expired(start + budget));
        }
        assert!(WalkDeadline::new(start, Duration::ZERO).expired(start));
    }

    #[test]
    fn candidate_budget_bounds_the_workspace_walk() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path();
        for index in 0..40 {
            let dir = root.join(format!("dir_{:02}", index % 7));
            std::fs::create_dir_all(&dir).expect("mkdir");
            std::fs::write(dir.join(format!("file_{index:02}.txt")), "x").expect("write");
        }
        assert!(collect_workspace_candidates(root, 0, Duration::from_secs(5), Some(16)).is_empty());
        let bounded = collect_workspace_candidates(root, 5, Duration::from_secs(5), Some(16));
        assert!(!bounded.is_empty(), "the walk should collect something");
        assert!(
            bounded.len() <= 5,
            "candidate budget must cap the walk, got {} paths",
            bounded.len()
        );
    }

    #[test]
    fn cancellable_workspace_file_search_matches_full_ranking_across_batches() {
        let temp = monorepo_fixture();
        let root = temp.path();
        let stopped = AtomicBool::new(false);
        for index in 0..530 {
            std::fs::write(root.join(format!("r_é_{index:03}.tsx")), "").expect("entry");
        }
        for needle in ["tx", "é_53", "tui", "not-present"] {
            let ranked = search_workspace_files(root, needle, 15)
                .into_iter()
                .map(|hit| hit.path)
                .collect::<Vec<_>>();
            assert_eq!(workspace_file_paths(root, needle, 15, &stopped), ranked);
        }
        assert_eq!(
            workspace_file_paths(root, "", 25, &stopped),
            list_workspace_files(root, 25)
        );
        assert!(workspace_file_paths(root, "tx", 0, &stopped).is_empty());
        stopped.store(true, Ordering::Release);
        for query in ["", "tui"] {
            assert!(workspace_file_paths(root, query, 50, &stopped).is_empty());
        }
    }

    #[test]
    fn search_workspace_files_ranks_deep_matches_and_respects_limit() {
        let temp = monorepo_fixture();
        let root = temp.path();
        let tui = search_workspace_files(root, "tui", 5);
        assert_eq!(
            tui.first().map(|matched| matched.path.as_str()),
            Some("crates/tui/src/tui.rs"),
            "deep @tui search must rank the exact path first: {tui:?}"
        );
        assert!(tui
            .iter()
            .all(|matched| matched.path != "apps/desktop/src/components/a_000.tsx"));
        let guide = search_workspace_files(root, "guide", 5);
        assert!(guide.iter().any(|matched| matched.path == "docs/guide.md"));
        assert!(search_workspace_files(root, "zzzz-no-such-file", 5).is_empty());
        assert!(search_workspace_files(root, "tui", 0).is_empty());
        assert_eq!(search_workspace_files(root, "", 3).len(), 3);
        assert_eq!(search_workspace_files(root, "tui", 1).len(), 1);
    }
    #[test]
    fn bucket_quota_keeps_flat_directories_from_swallowing_the_walk() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path();
        for index in 0..30 {
            let dir = root.join("apps/big/sub_0");
            std::fs::create_dir_all(&dir).expect("mkdir");
            std::fs::write(dir.join(format!("f_{index:02}.tsx")), "").expect("write");
        }
        for index in 0..30 {
            let dir = root.join("apps/big/sub_1");
            std::fs::create_dir_all(&dir).expect("mkdir");
            std::fs::write(dir.join(format!("g_{index:02}.tsx")), "").expect("write");
        }
        for relative in [
            "crates/tui/src/tui.rs",
            "crates/tui/src/main.rs",
            "crates/tui/src/other.rs",
            "docs/guide.md",
            "src/main.rs",
        ] {
            let path = root.join(relative);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(path, "").expect("write");
        }

        let limited: Vec<String> =
            collect_workspace_candidates(root, 4096, Duration::from_secs(5), Some(3));
        let apps: Vec<&String> = limited
            .iter()
            .filter(|path| path.starts_with("apps/big/"))
            .collect();
        assert_eq!(
            apps.len(),
            3,
            "a flat bucket must be capped at the quota: {apps:?}"
        );
        assert!(
            limited.contains(&"crates/tui/src/tui.rs".to_owned()),
            "other buckets must still be collected: {limited:?}"
        );
        assert!(limited.contains(&"docs/guide.md".to_owned()));
        assert!(limited.contains(&"src/main.rs".to_owned()));

        // Without a quota the same walk collects every file.
        let unlimited: Vec<String> =
            collect_workspace_candidates(root, 4096, Duration::from_secs(5), None);
        assert_eq!(
            unlimited
                .iter()
                .filter(|path| path.starts_with("apps/big/"))
                .count(),
            60
        );
    }
}
