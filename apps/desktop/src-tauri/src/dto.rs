//! JSON serializable DTOs returned by the desktop invoke commands.
//!
//! Storage and core types (`SessionRecord`, `Message`, `ModelSpec`) are not
//! modified; these small DTOs intentionally omit internal columns
//! (`workspace_path`) and pin the wire field names. Field names are
//! `snake_case`, matching [`opencode_core::AgentEvent`] payloads delivered on
//! the `"agent-event"` channel.

use opencode_core::message::{Message, MessagePart, Role};
use opencode_core::mode::AgentMode;
use opencode_core::model::ModelSpec;
use opencode_core::provider::ReasoningEffort;
use opencode_integrations::mcp::{McpAuthState, McpProtocol, McpTimeouts};
use opencode_storage::repository::SessionRecord;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// One persisted session (`sessions` row) exposed to the frontend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDto {
    /// Session UUID.
    pub id: Uuid,
    /// Parent session for `subagent` child sessions.
    pub parent_id: Option<Uuid>,
    /// A separate, historical fork link only in the active workspace. Plain
    /// metadata conversions (including export) intentionally omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_origin: Option<opencode_storage::fork_origin::ForkOrigin>,
    /// Human-readable title (empty until titled).
    pub title: String,
    /// Mode the session runs under (`build` / `plan` / `explore`).
    pub mode: AgentMode,
    /// Model catalog id recorded on the session row.
    pub model_id: String,
    /// Creation time, Unix epoch milliseconds.
    pub created_at: i64,
    /// Last mutation time, Unix epoch milliseconds.
    pub updated_at: i64,
}

impl From<&SessionRecord> for SessionDto {
    fn from(record: &SessionRecord) -> Self {
        Self {
            id: record.id,
            parent_id: record.parent_id,
            fork_origin: None,
            title: record.title.clone(),
            mode: record.mode,
            model_id: record.model_id.clone(),
            created_at: record.created_at,
            updated_at: record.updated_at,
        }
    }
}

/// One recent project (workspace) in the desktop project switcher.
///
/// Derived from the sessions table, grouped by `workspace_path`, plus the
/// active workspace. `updated_at` is the most recent session update in the
/// workspace (`0` when the current workspace has no sessions yet).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectDto {
    /// Normalized (`/`) canonical workspace path; the grouping key.
    pub path: String,
    /// Final path component for display (for example `tc-work`).
    pub name: String,
    /// Number of top-level sessions in the workspace (subagent children excluded).
    pub session_count: u32,
    /// Most recent session update in the workspace, Unix epoch milliseconds.
    pub updated_at: i64,
}

/// Human-readable display name for a workspace path: its final component,
/// tolerating `/` and `\` separators and trailing separators. Filesystem roots
/// (`/`, `C:\`) keep the raw path because they have no basename.
pub use opencode_tui::worktrees::project_name;

/// One top-level session in the cross-workspace Home / Search lists.
///
/// Carries the workspace path so a row can be opened from any project without
/// first loading that project's session list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HomeSessionDto {
    /// Session UUID.
    pub id: Uuid,
    /// Always `None` today (the overview lists top-level sessions only); kept
    /// so a row can become subagent-aware without a wire change.
    pub parent_id: Option<Uuid>,
    /// Human-readable title (empty until the detached titler lands).
    pub title: String,
    /// Mode the session runs under (`build` / `plan` / `explore`).
    pub mode: AgentMode,
    /// Model catalog id recorded on the session row.
    pub model_id: String,
    /// Normalized (`/`) canonical workspace path this session belongs to.
    pub workspace_path: String,
    /// Creation time, Unix epoch milliseconds.
    pub created_at: i64,
    /// Last mutation time, Unix epoch milliseconds.
    pub updated_at: i64,
}

impl From<&SessionRecord> for HomeSessionDto {
    fn from(record: &SessionRecord) -> Self {
        Self {
            id: record.id,
            parent_id: record.parent_id,
            title: record.title.clone(),
            mode: record.mode,
            model_id: record.model_id.clone(),
            workspace_path: record.workspace_path.clone(),
            created_at: record.created_at,
            updated_at: record.updated_at,
        }
    }
}

/// Identity for verifying a saved closed tab outside Home's recent rows.
#[derive(Debug, Clone, Serialize)]
pub struct ClosedChatOwner {
    /// A primary session requested by the workbench.
    pub id: Uuid,
    /// The recorded project must still be available in Home.
    pub workspace_path: String,
    /// Birth time, not the date of the last edit.
    pub created_at: i64,
}

/// A destination in one reviewed, ordered list of primary sessions.
/// The stamp is process-local and grants no access to another history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HomePageAnchor {
    pub offset: usize,
    pub stamp: String,
}

/// Adjacent metadata pages, present only for histories with more than 200 roots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HomePage {
    pub offset: usize,
    /// A continuation reply must match the requested destination exactly.
    pub stamp: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub newer: Option<HomePageAnchor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub older: Option<HomePageAnchor>,
    /// Scoped continuation when this global first page is also the complete
    /// first page of one project. Never valid for global navigation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_older: Option<HomePageAnchor>,
}

/// Home overview returned by `get_home_overview`.
///
/// Without a scope, projects follow the same grouping and order as
/// `list_projects`. An exact workspace filter applies before the
/// 200-session limit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HomeOverview {
    /// Normalized (`/`) canonical path of the active workspace.
    pub workspace_path: String,
    /// Used projects (current first), or only the selected project for a scoped lookup.
    pub projects: Vec<ProjectDto>,
    /// Recent top-level sessions across the listed projects, newest first.
    pub sessions: Vec<HomeSessionDto>,
    /// Navigation applies before archive and hidden filters, like the first page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<HomePage>,
    /// Running sessions across all projects, restricted to the returned
    /// session rows for a scoped lookup. Empty when idle.
    #[serde(default)]
    pub running_session_ids: Vec<String>,
}

/// T89: what a move-dialog location is: a project's root workspace or one of
/// its Git worktrees. Serialized `snake_case` (`root` / `worktree`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MoveTargetKind {
    /// A known project root (the primary checkout for a Git repository).
    Root,
    /// A linked Git worktree of a known project's repository.
    Worktree,
}

/// One valid target workspace for `move_session`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveTargetLocation {
    /// Canonical absolute workspace path with `/` separators; pass to `move_session`.
    pub path: String,
    /// Display name (the final path component).
    pub name: String,
    /// Whether this location is a project root or a Git worktree.
    pub kind: MoveTargetKind,
    /// Short checked-out branch for a worktree (`None` for non-Git roots /
    /// detached worktrees).
    #[serde(default)]
    pub branch: Option<String>,
    /// True for the moved session's **current** workspace (marked `Current`
    /// in the dialog and disabled; a move to it is a clean error).
    #[serde(default)]
    pub is_current: bool,
    /// True for the workspace currently displayed in the app.
    #[serde(default)]
    pub is_active: bool,
}

/// One project group of move targets: the project's root workspace plus its
/// Git worktrees.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveTargetGroup {
    /// Canonical project path (the repository's primary checkout for a repo
    /// group, or the standalone project root).
    pub project_path: String,
    /// Display name of the project.
    pub project_name: String,
    /// True when this group contains the moved session's current workspace.
    #[serde(default)]
    pub is_current: bool,
    /// True when this group contains the currently displayed workspace.
    #[serde(default)]
    pub is_active: bool,
    /// Every valid target in this group (current location included, disabled).
    pub locations: Vec<MoveTargetLocation>,
}

/// Exact destructive effects for the currently selected move destination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionMovePreview {
    pub review_id: Uuid,
    pub session_id: Uuid,
    pub title: String,
    pub source: String,
    pub destination: String,
    pub branch: Option<String>,
    pub workers: usize,
    pub snapshots: usize,
}

/// T89: valid move targets for one session, returned by `move_session_targets`.
///
/// `groups` is ordered with the session's current project first, then the
/// active workspace's project, then most recently updated projects. The host
/// validates `move_session` against exactly this catalog: an arbitrary path
/// outside the listed locations is rejected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveTargets {
    /// Session the targets were listed for.
    pub session_id: Uuid,
    /// Normalized (`/`) canonical workspace the session currently belongs to.
    pub workspace_path: String,
    /// Project groups with their root and worktree locations.
    pub groups: Vec<MoveTargetGroup>,
    /// Non-fatal problems listing worktrees for some project (for example Git
    /// unavailable). The project root is still listed; the dialog offers Retry.
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Deterministic export payload for the active session (`export_session_json`).
///
/// `session` is the same [`SessionDto`] the UI already receives; `messages`
/// reuses [`MessageDto`] so every stored part (text, tool calls, tool results,
/// step metadata, compaction summaries) round-trips exactly as the transcript
/// shows it. No `exported_at` timestamp is included: exporting an unchanged
/// session twice yields byte-identical JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionExport {
    /// Session metadata (id, title, mode, model, timestamps).
    pub session: SessionDto,
    /// Normalized (`/`) canonical workspace path the session belongs to.
    pub workspace_path: String,
    /// Every stored message, oldest first, with its parts.
    #[serde(serialize_with = "serialize_transfer")]
    pub messages: Vec<MessageDto>,
}

/// One stored transcript message.
///
/// `parts` uses the frozen [`MessagePart`] JSON (internally tagged with
/// `"type"`: `text`, `reasoning`, `tool_call`, `tool_result`, `compaction`,
/// `step_meta`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct MessageDto {
    /// Message UUID.
    pub id: Uuid,
    /// Owning session UUID.
    pub session_id: Uuid,
    /// Message author (`system` / `user` / `assistant` / `tool`).
    pub role: Role,
    /// Ordered message parts.
    pub parts: Vec<MessagePart>,
    /// Creation time, Unix epoch milliseconds.
    pub created_at: i64,
    // Present only on display messages. The binary data never enters this
    // DTO. Part offsets are in public order, after removing provider replay.
    #[serde(skip)]
    previews: Option<std::collections::BTreeMap<usize, RecordingPreview>>,
    // Result envelopes only. A missing field is a transfer or a legacy
    // payload. An empty array explicitly withholds all earlier live diffs.
    #[serde(skip)]
    tool_changes: Option<Vec<ToolChangeDto>>,
    // A closed, local display hint. Never trust one from a transferred row.
    #[serde(skip)]
    prompt_failure: Option<opencode_core::agent::PromptFailure>,
}

#[derive(Clone, PartialEq, Serialize)]
struct ToolChangeDto {
    message_id: Uuid,
    result_id: Uuid,
    call_id: String,
    name: String,
    diff: String,
}

impl std::fmt::Debug for ToolChangeDto {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolChangeDto").finish_non_exhaustive()
    }
}

impl From<&Message> for MessageDto {
    fn from(message: &Message) -> Self {
        Self {
            id: message.id,
            session_id: message.session_id,
            role: message.role,
            parts: message.public_parts().cloned().collect(),
            created_at: message.created_at,
            tool_changes: None,
            prompt_failure: None,
            previews: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct RecordingPreview {
    #[serde(rename = "type")]
    kind: &'static str,
    media_type: String,
    name: String,
    size: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
}

impl RecordingPreview {
    pub(crate) fn new(role: Role, media_type: &str, name: Option<&str>, data: &str) -> Self {
        use opencode_core::recording::{
            recording_kind, sanitize_recording_name, MAX_ENCODED_RECORDING_LEN, MAX_RECORDING_BYTES,
        };
        use sha2::{Digest, Sha256};
        // The ingress and draft commands validate the complete payload.
        // Count standard padded base64 without decoding it on every refresh.
        let valid = role == Role::User
            && recording_kind(media_type).is_some()
            && data.len() <= MAX_ENCODED_RECORDING_LEN
            && data.len().is_multiple_of(4);
        let size = if valid {
            data.trim_end_matches('=').len() * 3 / 4
        } else {
            0
        };
        let valid = valid && (1..=MAX_RECORDING_BYTES).contains(&size);
        let mime = if valid {
            media_type
        } else {
            "application/octet-stream"
        };
        Self {
            kind: "recording",
            media_type: mime.into(),
            name: sanitize_recording_name(mime, if valid { name } else { None }),
            size: if valid { size } else { 0 },
            sha256: valid.then(|| format!("{:x}", Sha256::digest(data.as_bytes()))),
        }
    }
}

impl MessageDto {
    pub(crate) fn display_failure(&mut self, failure: opencode_core::agent::PromptFailure) {
        if self.role == Role::User {
            self.prompt_failure = Some(failure);
        }
    }

    pub(crate) fn display_changes(
        &mut self,
        changes: Vec<opencode_storage::repository::SavedToolChange>,
    ) {
        if self.role != Role::Tool {
            return;
        }
        self.tool_changes = Some(
            changes
                .into_iter()
                .filter(|change| change.result_id == self.id)
                .map(|change| ToolChangeDto {
                    message_id: change.message_id,
                    result_id: change.result_id,
                    call_id: change.call_id,
                    name: change.name,
                    diff: change.diff,
                })
                .collect(),
        );
    }

    /// Build a reference projection for tests that also check the raw transfer.
    #[cfg(test)]
    pub(crate) fn history(message: &Message) -> Self {
        Self::with_previews(message.clone(), Default::default())
    }

    /// Take ownership of one display row. Preserve public part order and
    /// pair each recording with its proof, even for duplicate filenames.
    /// Only transfer and explicit draft restore call From directly.
    pub(crate) fn with_previews(
        mut message: Message,
        mut indexed: std::collections::BTreeMap<usize, RecordingPreview>,
    ) -> Self {
        // The timeline query already excludes provider replay. Use the
        // public projection for any other source with private parts.
        if message.public_parts().count() != message.parts.len() {
            message.parts = message.public_parts().cloned().collect();
        }
        let mut previews = std::collections::BTreeMap::new();
        for (index, part) in message.parts.iter_mut().enumerate() {
            let MessagePart::Recording {
                media_type,
                name,
                data,
            } = part
            else {
                continue;
            };
            let preview = indexed.remove(&index).unwrap_or_else(|| {
                RecordingPreview::new(message.role, media_type, name.as_deref(), data)
            });
            *part = MessagePart::recording(&preview.media_type, "", Some(preview.name.clone()));
            previews.insert(index, preview);
        }
        Self {
            id: message.id,
            session_id: message.session_id,
            role: message.role,
            parts: message.parts,
            created_at: message.created_at,
            tool_changes: None,
            prompt_failure: None,
            previews: (!previews.is_empty()).then_some(previews),
        }
    }
}

impl Serialize for MessageDto {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::{SerializeSeq, SerializeStruct};
        struct Parts<'a>(&'a MessageDto);
        impl Serialize for Parts<'_> {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let mut parts = serializer.serialize_seq(Some(self.0.parts.len()))?;
                for (index, part) in self.0.parts.iter().enumerate() {
                    if let (MessagePart::Recording { .. }, Some(previews)) =
                        (part, &self.0.previews)
                    {
                        let preview = previews.get(&index).ok_or_else(|| {
                            serde::ser::Error::custom("Missing recording preview.")
                        })?;
                        parts.serialize_element(preview)?;
                    } else {
                        parts.serialize_element(part)?;
                    }
                }
                parts.end()
            }
        }
        let mut row = serializer.serialize_struct(
            "MessageDto",
            5 + usize::from(self.tool_changes.is_some())
                + usize::from(self.prompt_failure.is_some()),
        )?;
        if let Some(failure) = self.prompt_failure {
            use opencode_core::agent::PromptFailure;
            let category = match failure {
                PromptFailure::AccessDenied => "access_denied",
                PromptFailure::RateLimited => "rate_limited",
                PromptFailure::Rejected => "rejected",
                PromptFailure::Connection => "connection",
                PromptFailure::Failed => "failed",
            };
            row.serialize_field("prompt_failure", category)?;
        }
        if let Some(changes) = &self.tool_changes {
            row.serialize_field("tool_changes", changes)?;
        }
        row.serialize_field("id", &self.id)?;
        row.serialize_field("session_id", &self.session_id)?;
        row.serialize_field("role", &self.role)?;
        row.serialize_field("parts", &Parts(self))?;
        row.serialize_field("created_at", &self.created_at)?;
        row.end()
    }
}

fn serialize_transfer<S: serde::Serializer>(
    messages: &[MessageDto],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    if messages.iter().any(|message| {
        message.previews.is_some()
            || message.tool_changes.is_some()
            || message.prompt_failure.is_some()
    }) {
        return Err(serde::ser::Error::custom(
            "A display preview cannot be exported as a session.",
        ));
    }
    messages.serialize(serializer)
}

/// One global permission row for the Settings → Permissions editor (T6.3).
///
/// `effect` is the effective **global** setting for the action: a string entry
/// maps directly; a pattern table reports a catch-all `*`/`**` rule, else its
/// uniform effect, else `ask` for a mixed table; a missing action reports
/// `ask` (the permission engine fallback). `has_pattern_rules` flags that
/// saving replaces per-action pattern rules with one rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionSettingDto {
    /// Canonical action key: `read`, `edit`, `glob`, `grep`, `shell`, `webfetch`, `subagent`.
    pub action: String,
    /// Effective global effect: `allow`, `ask` or `deny`.
    pub effect: String,
    /// True when the global config carries a pattern table for this action.
    pub has_pattern_rules: bool,
    /// Number of pattern rules in that table (0 for a string/missing entry).
    pub pattern_count: u32,
    /// Explicit global pattern rules for this action in **engine evaluation
    /// order** (mirrors the config loader: less specific globs first so the
    /// last matching rule wins, `*`/`**` catch-alls before specific entries;
    /// equal specificity keeps declared order). A single string shorthand
    /// (`edit = "ask"`) has no explicit pattern rules and yields an empty
    /// list. Project rules are never included.
    pub rules: Vec<PermissionPatternDto>,
}

/// One explicit **global** pattern rule for a permission action (T19).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionPatternDto {
    /// Canonical action key: `read`, `edit`, `glob`, `grep`, `shell`, `webfetch`, `subagent`.
    pub action: String,
    /// Glob pattern as written in `[permissions.<action>]` (for example `git *` or `src/**`).
    pub pattern: String,
    /// Effect for this pattern: `allow`, `ask` or `deny`.
    pub effect: String,
}

/// OAuth settings of one remote MCP server (T67) — **secret-free**.
///
/// The configured `client_secret` value is never sent; only
/// [`McpOAuthSettingDto::has_client_secret`] says whether one is stored. Tokens
/// live in the separate `0600` token file and never reach the webview either.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpOAuthSettingDto {
    /// False only when the global config sets `oauth = false` for this server.
    pub enabled: bool,
    /// True when the config contains an `oauth` key (`true`, `false` or a table).
    pub configured: bool,
    /// Pre-registered client id (not a secret), when configured.
    pub client_id: Option<String>,
    /// Whether a client secret is stored — the value itself is never exposed.
    pub has_client_secret: bool,
    /// Requested OAuth scope, when configured.
    pub scope: Option<String>,
    /// Pre-registered loopback redirect URI, when configured.
    pub redirect_uri: Option<String>,
    /// Explicit authorization-server metadata URL, when configured.
    pub auth_server_metadata_url: Option<String>,
}

/// Auth state of one MCP server (T67): `none` / `needs_auth` / `pending` /
/// `authorized` / `error` plus a clean detail message. Never carries tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpAuthStatusDto {
    /// Current auth state.
    pub auth: McpAuthState,
    /// Clean user-facing detail, if any.
    pub auth_message: Option<String>,
}

/// One **global** MCP server for the Settings → MCP servers list (T6.3, made
/// manageable in T13).
///
/// `env` and `headers` **values** are intentionally absent: secrets are never
/// exposed to the webview. Only the configured entry *names* are exposed
/// (`env_keys` / `header_keys`) so the edit form can show "configured — leave
/// blank to keep" rows without ever receiving a secret. Project
/// `opencode.toml` MCP entries are ignored and never listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerSettingDto {
    /// Config map key (`[mcp.servers.<name>]`).
    pub name: String,
    /// Normalized transport: `stdio` or `http`.
    pub transport: String,
    /// Configured preference. Unversioned registrations keep their original handshake.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<McpProtocol>,
    /// Explicit phase overrides only. Empty inherits, null is malformed.
    #[serde(default)]
    pub timeout: Option<McpTimeouts>,
    /// `command args…` for stdio or the URL for HTTP servers (no secrets).
    pub summary: String,
    /// Whether the global config enables this server.
    pub enabled: bool,
    /// Explicit metadata discovery only. Every skill read needs a fresh decision.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skills: bool,
    /// Opaque review of this exact saved registration, never a digest of its secrets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills_revision: Option<String>,
    /// Opaque review of this HTTP registration, account and owner document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_revision: Option<String>,
    /// Exact stdio command (empty for HTTP servers) — same data as `summary`,
    /// needed to prefill the edit form.
    pub command: String,
    /// Exact stdio arguments (empty for HTTP servers).
    pub args: Vec<String>,
    /// Working directory from the global stdio registration only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The local child may request its fixed directory over roots/list.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub share_cwd: bool,
    /// Exact HTTP URL (empty for stdio servers).
    pub url: String,
    /// Sorted names of configured environment variables — **never** values.
    pub env_keys: Vec<String>,
    /// Sorted names of configured request headers — **never** values.
    pub header_keys: Vec<String>,
    /// Whether the live runtime currently has this server connected (T57). False for
    /// disabled, failed or not-yet-connected entries.
    pub connected: bool,
    /// Number of tools registered from the connected server (0 when not connected).
    pub tool_count: usize,
    /// Number of prompts cached from the connected server's `prompts/list` (T57).
    pub prompt_count: usize,
    /// Number of resources cached from the connected server's `resources/list` (T57).
    pub resource_count: usize,
    /// Number of resource templates cached from `resources/templates/list` (T57).
    pub resource_template_count: usize,
    /// True when the connected server supplied non-empty `initialize` instructions (T57).
    /// The instructions text itself is never sent to the webview.
    pub has_instructions: bool,
    /// OAuth auth state for this server (T67): `none`, `needs_auth`, `pending`,
    /// `authorized` or `error`. `pending`/`error` are desktop sign-in overrides;
    /// the live state comes from the MCP manager (or the token store on connect).
    pub auth: McpAuthState,
    /// Clean auth detail (why sign-in is needed / what failed), if any.
    pub auth_message: Option<String>,
    /// OAuth settings of this remote server (never the client secret/tokens).
    pub oauth: McpOAuthSettingDto,
}

/// JSON accepts only a nonnegative integer or a percentage string.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SummaryBuffer {
    Tokens(u32),
    Percentage(String),
}

fn required_nullable<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Option::deserialize(deserializer)
}

/// An edit is a complete snapshot. Missing nullable keys cannot silently
/// reset the user's route or budget.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompactionSettings {
    /// Visible model IDs only. The host preserves unavailable entries.
    pub native_models: Vec<String>,
    pub automatic: bool,
    pub background: bool,
    #[serde(deserialize_with = "required_nullable")]
    pub model: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub buffer: Option<SummaryBuffer>,
    #[serde(deserialize_with = "required_nullable")]
    pub keep_tokens: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeCompactionRoute {
    pub model: String,
    pub provider: String,
    pub ready: bool,
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionOverview {
    /// Verified direct routes from the local catalog. No credential data.
    pub native_routes: Vec<NativeCompactionRoute>,
    pub native_available: Vec<String>,
    pub native_ready: bool,
    pub native_active: bool,
    pub native_hidden: bool,
    pub saved: CompactionSettings,
    pub effective: CompactionSettings,
    pub window: Option<u32>,
    pub trigger_tokens: Option<u32>,
    pub model_available: bool,
}

/// A selectable global primary, with the model override visible to this
/// workspace. Only public labels reach the settings page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewChatAgentChoice {
    pub id: String,
    pub model_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewChatAgentSettings {
    pub workspace_path: String,
    pub revision: String,
    /// None when the saved declaration is unavailable or private.
    pub selected: Option<String>,
    pub choices: Vec<NewChatAgentChoice>,
}

/// Locally saved accounts, bound to this review. Credential revisions and
/// credential material stay in the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderProfiles {
    pub workspace_path: String,
    pub revision: String,
    pub providers: Vec<crate::app::provider_profiles::ProfileGroup>,
}

/// Only declaration presence leaves the checked configuration. A project
/// may name a private selector, or one that later resolves to a fallback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectModelOverrides {
    pub workspace: String,
    pub title: bool,
    pub explore: bool,
    pub general: bool,
}

/// Display-only snapshot. Executable paths, arguments and environment
/// stay in the host, including when the lookup fails.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FormatterStatus {
    pub total: usize,
    pub entries: Vec<FormatterPresence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FormatterPresence {
    pub name: String,
    pub extensions: Vec<String>,
    pub extension_count: usize,
    pub found: bool,
}

/// Settings overview returned by `get_settings_overview` / `set_permission` (T6.3).
/// (T82 adds the `custom_agent_rows` list whose optional `temperature` is an
/// `f32`, so the overview is `PartialEq` rather than `Eq`.)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingsOverview {
    /// Main document receipt for the ordered global permission rules.
    /// Offline and superseded overviews cannot authorize an edit.
    #[serde(default)]
    pub permission_revision: Option<String>,
    /// Live choices for future chats. Never reselect the displayed chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_chat_agent: Option<NewChatAgentSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_profiles: Option<ProviderProfiles>,
    /// Populated from a live, authenticated runtime. Offline snapshots
    /// must not imply that a particular provider or context is available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction: Option<CompactionOverview>,
    /// Path of the global config file (`<config_dir>/opencode-rs/config.toml`).
    pub config_path: String,
    /// None without a current review of this workspace's project settings.
    #[serde(default)]
    pub project_model_overrides: Option<ProjectModelOverrides>,
    /// Global `title_model` setting (T19): dedicated model id for detached
    /// session title generation, or `None` for **Automatic** (the explore
    /// model, else the chat model). The runtime falls back to Automatic when a
    /// configured model is unavailable.
    pub title_model: Option<String>,
    /// T90: global `auto_resume` preference: when `true` (the default and
    /// OpenCode-parity behavior), a background shell that finishes while its
    /// session is idle in the active workspace automatically starts a new turn
    /// delivering the pending completion notice(s). Persisted as top-level
    /// `auto_resume` in the global config; applied immediately by
    /// `set_auto_resume`.
    #[serde(default = "default_auto_resume")]
    pub auto_resume: bool,
    /// Global preference, distinct from project opt-outs. No formatter
    /// commands, arguments or environment values cross the IPC boundary.
    #[serde(default)]
    pub format_on_edit: bool,
    /// Trusted opt-in, before project opt-outs. Absent on offline or stale overviews.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lsp_navigation: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lsp_navigation_workspace: Option<String>,
    /// Project veto or no enabled language routes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lsp_navigation_blocked: Option<bool>,
    /// Do not replace a disabled LSP config or a custom server named tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lsp_navigation_locked: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language_servers: Option<Vec<opencode_integrations::lsp::LanguageServerRoute>>,
    /// Whether the model can save versioned files in a local chat.
    pub local_artifacts: bool,
    /// Global user preference, independent of this workspace's veto.
    #[serde(default)]
    pub openai_decisions: bool,
    #[serde(default)]
    pub decisions_blocked: bool,
    /// Emit null when the overview has no live owner. Omitting the key
    /// would incorrectly signal an older host without a scoped command.
    #[serde(default)]
    pub openai_decisions_workspace: Option<String>,
    /// Global opt-in for separate paid Google classifications. Independent
    /// of the OpenAI setting and the selected chat model.
    #[serde(default)]
    pub google_decisions: bool,
    /// Global consent is on but this workspace cannot apply it.
    #[serde(default)]
    pub google_decisions_blocked: bool,
    /// Only a live overview may identify the project for a settings edit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub google_decisions_workspace: Option<String>,
    /// Global setting for supplemental skill discovery in each workspace.
    #[serde(default)]
    pub compatible_skills: bool,
    /// Snapshot workspace key that owns the rows and project veto.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compatible_skills_workspace: Option<String>,
    /// True while global discovery is enabled and the workspace vetoes it.
    #[serde(default)]
    pub compatible_skills_blocked: bool,
    /// Read-only compatible entries, separate from the native editor.
    #[serde(default)]
    pub compatible_skill_rows: Vec<CompatibleSkillRowDto>,
    /// Explicit global choices, independent of the project's effective policy.
    #[serde(default)]
    pub anthropic_thinking_titles: bool,
    #[serde(default)]
    pub thinking_titles_blocked: bool,
    #[serde(default)]
    pub anthropic_thinking_updates: bool,
    #[serde(default)]
    pub thinking_updates_blocked: bool,
    #[serde(default)]
    pub openai_responses_websocket: bool,
    #[serde(default)]
    pub openai_responses_websocket_blocked: bool,
    #[serde(default)]
    pub openai_concise_responses: bool,
    #[serde(default)]
    pub openai_concise_responses_blocked: bool,
    #[serde(default)]
    pub mcp_app_views: bool,
    #[serde(default)]
    pub mcp_app_views_blocked: bool,
    /// Global permission to request individually reviewed desktop handoffs.
    #[serde(default)]
    pub session_control: bool,
    /// The active workspace has opted out of the global preference.
    #[serde(default)]
    pub session_control_blocked: bool,
    #[serde(default)]
    pub formatter_count: usize,
    /// Global subagent (Explore) model setting (T41): the model used by
    /// Explore subagents, compaction and Automatic title generation, read from
    /// `[agents.explore] model` in the global config, or `None` for
    /// **Automatic** (follow the chat model). A project `opencode.toml`
    /// `[agents.explore] model` can still override this at runtime; the
    /// overview always reports the global preference. The runtime warns and
    /// falls back to Automatic when the configured model is unavailable.
    pub subagent_model: Option<String>,
    /// Global General subagent model setting (T47): the model used by the
    /// write-capable General child of the `subagent` tool, read from
    /// `[agents.general] model` in the global config, or `None` for
    /// **Automatic** (follow the chat model). A project `opencode.toml`
    /// `[agents.general] model` can still override this at runtime; the
    /// overview always reports the global preference. The runtime warns and
    /// falls back to the chat model when the configured model is unavailable.
    /// It never affects the main chat model, Explore, compaction or titling.
    pub general_model: Option<String>,
    /// Loaded custom agent definitions (T52/T65: primary, subagent and all
    /// modes), sorted by name, read from the global `agents/` dir and the
    /// workspace `.opencode/agents/` dir (project overrides global). This key
    /// keeps its original read-only shape: only the one-line description and
    /// the compact tool summary are exposed; the editor uses the additive
    /// `custom_agent_rows` list (T82) for prompt bodies and details.
    pub custom_agents: Vec<CustomAgentSettingDto>,
    /// Non-fatal custom-agent loader notices (skipped invalid/hidden/disabled
    /// definitions and ignored OpenCode fields); secret-free.
    pub custom_agent_notices: Vec<String>,
    /// T82: every valid custom-agent file row for Settings → Agents (project
    /// and global scopes, shadowed rows, disabled rows and `agent/` alias
    /// rows), read live from disk. Prompt bodies are user content shown only in
    /// their own Settings editor.
    pub custom_agent_rows: Vec<CustomAgentRowDto>,
    /// The nine canonical permission actions in fixed order.
    pub permissions: Vec<PermissionSettingDto>,
    /// Global defaults before per-server overrides. Empty means built-in.
    #[serde(default)]
    pub mcp_timeout_defaults: Option<McpTimeouts>,
    /// Global MCP servers sorted by name (read-only; env/headers never included).
    pub mcp_servers: Vec<McpServerSettingDto>,
    /// Custom slash commands (T79) from the project `.opencode/commands/` and
    /// global `commands/` directories, read live from disk. For each name the
    /// project row (effective) comes before a shadowed global row; both scopes
    /// stay visible so either file can be edited or deleted. Templates are user
    /// content shown only in the user's own Settings/editor.
    pub custom_commands: Vec<CustomCommandSettingDto>,
    /// Non-fatal custom-command loader notices (skipped malformed/symlinked
    /// files or directories); secret-free.
    pub custom_command_notices: Vec<String>,
    /// T86: every custom-skill file row for Settings → Skills (project and
    /// global scopes, including shadowed rows), read live from disk.
    /// Instructions bodies are user content shown only in their own Settings
    /// editor.
    pub custom_skill_rows: Vec<CustomSkillRowDto>,
    /// Non-fatal custom-skill loader notices (skipped malformed/symlinked
    /// files or folders); secret-free.
    pub custom_skill_notices: Vec<String>,
    /// T116: saved default web-search provider preference from the global
    /// `[websearch] provider` key: `auto` (Tavily first, then Exa fallback),
    /// `tavily`, `exa` or `off` (disable built-in searches). Missing provider values read
    /// as `auto`. The `websearch` agent tool and `test_websearch` read the
    /// global config live, so the same preference is shared by desktop, TUI
    /// and CLI. Explicit provider arguments never override Off.
    pub websearch_provider: String,
    /// T116: whether a `TAVILY_API_KEY` value is configured for the active
    /// workspace — T107 env-secret store (project over global) then process
    /// env. Presence only: the value, length and source are never exposed.
    pub tavily_key_set: bool,
    /// T116: whether an `EXA_API_KEY` value is configured for the active
    /// workspace — T107 env-secret store (project over global) then process
    /// env. Presence only: the value, length and source are never exposed.
    pub exa_key_set: bool,
}

/// T116: one top result returned by the Settings "Test search" check.
///
/// Title + validated `http`/`https` URL only; snippets, raw provider bodies,
/// request URLs and API keys never cross IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebsearchTestHitDto {
    /// Bounded, sanitized result title.
    pub title: String,
    /// Display-only result URL (never fetched by the UI).
    pub url: String,
}

/// T116: result of the Settings "Test search" check (`test_websearch`).
///
/// No secrets, snippets or raw bodies: the winning provider, whether a
/// fallback happened and its body-free reason, the result count, the top 3
/// title/URL pairs and the measured latency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebsearchTestResultDto {
    /// Winning provider id (`tavily` or `exa`).
    pub provider: String,
    /// True when the preferred provider failed/returned nothing and a second
    /// provider answered (only possible for the `auto` preference).
    pub fallback: bool,
    /// Body-free, key-free fallback reason (e.g. `Tavily: rate limited (HTTP
    /// 429)`); `None` when no fallback happened.
    pub fallback_note: Option<String>,
    /// Total usable results the provider returned (before the top-3 slice).
    pub results_count: usize,
    /// At most 3 results: title + URL only.
    pub top: Vec<WebsearchTestHitDto>,
    /// Wall-clock duration of the provider attempt(s) in milliseconds.
    pub latency_ms: u64,
}

/// One custom command file row for Settings → Commands (T79).
///
/// Lists a project or global `.md` command even when a same-named command in
/// the other scope shadows it: `overrides_global` marks the effective project
/// row, `shadowed` marks the hidden global row. `extra_fields` names unknown
/// T91: `agent`, `model` and `subtask` are managed execution fields with their
/// own typed properties below; `extra_fields` names only *unknown* frontmatter
/// keys that the editor preserves verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomCommandSettingDto {
    /// Command name without the leading slash (filename stem).
    pub name: String,
    /// One-line `description` frontmatter value, or `None` when absent.
    pub description: Option<String>,
    /// Optional `argument-hint` frontmatter value.
    pub argument_hint: Option<String>,
    /// T91: optional `agent` frontmatter value (`build`/`plan`, a loaded
    /// custom primary, or `explore`/`general`/a subagent with `subtask`).
    pub agent: Option<String>,
    /// T91: optional `model` frontmatter value (catalog model id).
    pub model: Option<String>,
    /// T91: `subtask` frontmatter boolean (default `false`): run the expanded
    /// template as a child task instead of a main turn.
    pub subtask: bool,
    /// Prompt template body (Markdown, may contain `$ARGUMENTS` / `$1..$N`).
    pub template: String,
    /// `project` (`.opencode/commands`) or `global` (`commands`) layer.
    pub scope: String,
    /// Source Markdown file path, normalized to `/` separators (display only).
    pub path: String,
    /// True for a project command that overrides a same-named global command.
    pub overrides_global: bool,
    /// True for a global command hidden by a same-named project command.
    pub shadowed: bool,
    /// Names of unknown frontmatter keys preserved verbatim on edit (`agent`,
    /// `model` and `subtask` are managed and never listed here).
    pub extra_fields: Vec<String>,
}

/// Editor input for `save_custom_command` (T79): the validated fields of one
/// project or global command Markdown file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomCommandInputDto {
    /// Command name without the leading slash (`[a-z0-9][a-z0-9_-]{0,31}`).
    pub name: String,
    /// Required one-line description (≤200 characters).
    pub description: String,
    /// Optional one-line argument hint (≤120 characters); blank means none.
    #[serde(default)]
    pub argument_hint: Option<String>,
    /// T91: optional `agent` (primary/subagent name or built-in); blank/omitted
    /// means the session's current agent.
    #[serde(default)]
    pub agent: Option<String>,
    /// T91: optional `model` (catalog model id); blank/omitted means the
    /// session's current model (or the selected agent's model override).
    #[serde(default)]
    pub model: Option<String>,
    /// T91: run the expanded template as a child task (`subtask: true`).
    #[serde(default)]
    pub subtask: bool,
    /// Required prompt template body (≤16 KiB).
    pub body: String,
    /// `project` or `global`.
    pub scope: String,
}

/// T91: per-invocation overrides expanded from a typed custom command's
/// frontmatter. Sent with `send_prompt` / `send_prompt_to_session` (and stored
/// on queued follow-ups) so a command's `agent` / `model` / `subtask` apply to
/// that invocation only — the session's saved agent, model and mode stay
/// untouched. `title` is an optional child-session title for `subtask: true`
/// (the command's description).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CommandOverridesDto {
    /// `build`, `plan`, `explore`, `general` or a loaded custom agent name.
    #[serde(default)]
    pub agent: Option<String>,
    /// Catalog model id for this turn / child task.
    #[serde(default)]
    pub model: Option<String>,
    /// Run the expanded template as a child task instead of a main turn.
    #[serde(default)]
    pub subtask: bool,
    /// Optional child-session title used only when `subtask` is true.
    #[serde(default)]
    pub title: Option<String>,
}

/// Workspace-relative identification only. Never serialize the body or
/// inject an additional filesystem location into the native skill editor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompatibleSkillRowDto {
    /// Exact skill tool ID, unique in the effective registry.
    pub id: String,
    /// Skill display name.
    pub name: String,
    /// Source relative to the current workspace in slash notation.
    pub path: String,
    /// Eligible for model guidance, subject to description and permissions.
    pub autoinvoke: bool,
}

/// One custom skill file row for Settings → Skills (T86).
///
/// Lists every valid project/global `SKILL.md`: a global skill shadowed by a
/// same-id project skill stays visible with `shadowed = true`. `id` is the
/// folder name under `skills/`; `name` is the display `name` frontmatter
/// (defaulting to the id); `body` is the Markdown body after the frontmatter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomSkillRowDto {
    /// Skill id (folder name, e.g. `release-notes`).
    pub id: String,
    /// Display name (`name` frontmatter, or the id when absent).
    pub name: String,
    /// One-line `description` frontmatter, or `None` when absent.
    pub description: Option<String>,
    /// Instructions body (Markdown after the frontmatter) for the editor.
    pub body: String,
    /// `project` (`.opencode/skills`) or `global` (`skills`) layer.
    pub scope: String,
    /// Source `SKILL.md` path, normalized to `/` separators (display only).
    pub path: String,
    /// True for a project row that overrides a same-id global skill.
    pub overrides_global: bool,
    /// True for a global row hidden by a same-id project skill.
    pub shadowed: bool,
    /// Names of unknown frontmatter keys preserved verbatim on edit.
    pub extra_fields: Vec<String>,
}

/// Editor input for `save_custom_skill` (T86): the validated fields of one
/// project or global `<id>/SKILL.md` file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomSkillInputDto {
    /// Skill id (`[a-z0-9][a-z0-9_-]{0,31}`); locked on edit.
    pub id: String,
    /// Optional display name (`name` frontmatter); blank/`null` = the id.
    #[serde(default)]
    pub name: Option<String>,
    /// Required one-line description (≤240 characters).
    pub description: String,
    /// Required instructions body (≤32 KiB).
    pub body: String,
    /// `project` or `global`.
    pub scope: String,
}

/// Default primary agent id: the built-in agentic **Build** agent (T65).
pub fn default_agent_id() -> String {
    "build".to_owned()
}

// ---------------------------------------------------------------------------
// T107: env secrets (Settings → Secrets)
// ---------------------------------------------------------------------------

/// Write-only metadata for one stored env secret. **Never** carries the value,
/// its length or a hash of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvSecretDto {
    /// Environment variable name (`[A-Z][A-Z0-9_]{0,63}`).
    pub name: String,
    /// `global` or `project`.
    pub scope: String,
    /// Unix epoch milliseconds when the value was last set or rotated.
    pub updated_at: i64,
}

/// T107: Settings → Secrets overview for the active workspace: metadata only,
/// split by scope. Values never appear in any IPC response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvSecretsOverview {
    /// Canonical workspace root that project secrets are keyed by.
    pub workspace_path: String,
    /// Basename shown in the Project section.
    pub workspace_name: String,
    /// Global-scope secrets, sorted by name.
    pub global: Vec<EnvSecretDto>,
    /// Project-scope secrets for the active workspace, sorted by name.
    pub project: Vec<EnvSecretDto>,
    /// Maximum number of secrets allowed per scope.
    pub max_per_scope: usize,
}

/// T107: input for `set_env_secret`. `value` is write-only: it is never logged,
/// echoed in errors or returned in any response, and the custom `Debug` below
/// redacts it.
#[derive(Clone, Serialize, Deserialize)]
pub struct EnvSecretInputDto {
    /// Environment variable name (`[A-Z][A-Z0-9_]{0,63}`).
    pub name: String,
    /// Secret value (write-only; never echoed).
    pub value: String,
    /// `project` (default in the UI) or `global`.
    pub scope: String,
    /// Optional active-workspace guard: when present it must canonicalize to
    /// the workspace the host is currently displaying.
    #[serde(default)]
    pub workspace_path: Option<String>,
}

impl std::fmt::Debug for EnvSecretInputDto {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EnvSecretInputDto")
            .field("name", &self.name)
            .field("value", &"<redacted>")
            .field("scope", &self.scope)
            .field("workspace_path", &self.workspace_path)
            .finish()
    }
}

/// T90: default for [`SettingsOverview::auto_resume`] (on when absent).
pub fn default_auto_resume() -> bool {
    true
}

/// One loaded custom agent definition for the Settings → Models list (T52)
/// and for the composer's custom-primary picker (T65).
///
/// The read-only list shows the name, one-line description, layer scope, mode,
/// configured model override (or Automatic when `None`) and a compact tool
/// policy summary. The full system prompt body is never sent to the webview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomAgentSettingDto {
    /// Agent name (filename stem): `[a-z0-9][a-z0-9_-]{0,31}`.
    pub name: String,
    /// A safe, explicitly supplied description or a generic label. Never prompt text.
    pub description: String,
    /// `global` or `project`.
    pub scope: String,
    /// OpenCode mode: `primary` (main chat only), `subagent` (`subagent` tool
    /// only) or `all` (both).
    pub mode: String,
    /// Configured `model` override, or `None` for **Automatic** (the chat model).
    pub model: Option<String>,
    /// Compact tool policy summary (for example `Only: read, glob, grep`).
    pub tools: String,
}

/// One custom agent file row for Settings → Agents (T82).
///
/// Lists every valid project/global file: a global row shadowed by a
/// same-named project definition stays visible with `shadowed = true`; a
/// disabled row (`hidden: true` / `disable: true`) stays visible and editable
/// with `hidden = true`; an `agent/` alias-folder row is read-only (`alias =
/// true`) because writes always target the canonical `agents/` folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomAgentRowDto {
    /// Agent name (filename stem): `[a-z0-9][a-z0-9_-]{0,31}`.
    pub name: String,
    /// One-line description (frontmatter `description` or first body line).
    pub description: String,
    /// `project` (`.opencode/agents`) or `global` (`agents`) layer.
    pub scope: String,
    /// OpenCode mode: `primary`, `subagent` or `all`.
    pub mode: String,
    /// Configured `model` override, or `None` for **Automatic**.
    pub model: Option<String>,
    /// Compact tool policy summary (for example `Only: read, glob, grep`).
    pub tools: String,
    /// Tool policy kind: `inherit`, `allow` or `except`.
    pub tools_mode: String,
    /// Explicit tool names for `allow`/`except`; empty for `inherit`.
    pub tools_list: Vec<String>,
    /// Optional sampling temperature (`0..=2`).
    pub temperature: Option<f32>,
    /// Optional step budget (`1..=100`).
    pub steps: Option<usize>,
    /// System prompt body (Markdown) for the editor.
    pub prompt: String,
    /// Source Markdown file path, normalized to `/` separators (display only).
    pub path: String,
    /// True for a project row that overrides a same-named global definition.
    pub overrides_global: bool,
    /// True for a row hidden from the effective set (shadowed by a project row,
    /// the canonical `agents/` row, or the 64-agent cap).
    pub shadowed: bool,
    /// True for a row loaded from the legacy `agent/` alias folder; read-only
    /// here (move the file to `agents/` to edit it).
    pub alias: bool,
    /// True when the file has `hidden: true` or `disable: true`; the runtime
    /// skips it until the flag is removed.
    pub hidden: bool,
    /// Names of other frontmatter keys preserved verbatim on edit.
    pub extra_fields: Vec<String>,
    /// Parsed per-agent permission rules (T85), in evaluation order (canonical
    /// action order, then ascending pattern specificity). Project rows never
    /// contain `allow` entries: project agents can only narrow. The editor
    /// rebuilds its per-action policy selects and pattern rows from this list.
    pub permissions: Vec<AgentPermissionRuleDto>,
}

/// One parsed per-agent permission rule (T85) for the Settings → Agents
/// editor. `pattern` is `*` for an action-level policy or the glob pattern of
/// one pattern-map entry. `effect` is `allow`, `ask` or `deny`; `action` is the
/// canonical key (`shell` for the `bash` alias, also `mcp` and `browser`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPermissionRuleDto {
    /// Canonical action key: `read`, `edit`, `glob`, `grep`, `shell`,
    /// `webfetch`, `subagent`, `mcp` or `browser`.
    pub action: String,
    /// `*` for an action-level policy, otherwise the glob pattern.
    pub pattern: String,
    /// `allow`, `ask` or `deny`.
    pub effect: String,
}

/// Editor input for `save_custom_agent` (T82): the validated fields of one
/// project or global custom agent Markdown file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomAgentInputDto {
    /// Agent name (`[a-z0-9][a-z0-9_-]{0,31}`); locked on edit.
    pub name: String,
    /// Required one-line description (≤240 characters).
    pub description: String,
    /// `primary`, `subagent` or `all`.
    pub mode: String,
    /// Optional catalog model id; blank/`null` means Automatic.
    #[serde(default)]
    pub model: Option<String>,
    /// `inherit` (full toolset), `allow` (only these tools) or `except`.
    pub tools_mode: String,
    /// Tool names for `allow`/`except`; empty for `inherit`.
    #[serde(default)]
    pub tools: Vec<String>,
    /// Optional sampling temperature (`0..=2`).
    #[serde(default)]
    pub temperature: Option<f32>,
    /// Optional step budget (`1..=100`).
    #[serde(default)]
    pub steps: Option<usize>,
    /// Required system prompt body (≤32 KiB including frontmatter).
    pub prompt: String,
    /// True writes `hidden: true` so the runtime skips the agent.
    #[serde(default)]
    pub hidden: bool,
    /// Per-agent permission rules from the editor (T85). Rule scopes are
    /// assigned from `scope` on save; project rows can only narrow, so any
    /// `allow` entry is dropped by the host. `pattern: "*"` is the action-level
    /// policy; other patterns are pattern-map entries. Omitted by older
    /// callers = no permission rules.
    #[serde(default)]
    pub permissions: Vec<AgentPermissionRuleDto>,
    /// `project` or `global`.
    pub scope: String,
}

/// One server row in the OpenCode MCP import review (T29).
///
/// This DTO is **secret-free by construction**: only env/header key names are
/// copied from the parsed OpenCode entry (never values), and remote `summary`
/// is the display URL with userinfo, query and fragment stripped. `name` is
/// the exact OpenCode server key; an invalid TruongCode config-key slug stays
/// visible with `importable: false` and the reason in `notices`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpImportServerPreview {
    /// OpenCode server key (also the target `[mcp.servers.<name>]` key when importable).
    pub name: String,
    /// `local` (stdio command) or `remote` (streamable HTTP endpoint).
    pub kind: String,
    /// Validated preference only. Never expose raw, invalid config values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<McpProtocol>,
    /// Validated per-server timeout overrides included in the import.
    #[serde(default, skip_serializing_if = "McpTimeouts::is_empty")]
    pub timeout: McpTimeouts,
    /// Non-secret display line: `command args…` for local, sanitized URL for remote.
    pub summary: String,
    /// Sorted names of environment variables that would be imported — never values.
    pub env_keys: Vec<String>,
    /// Sorted names of request headers that would be imported — never values.
    pub header_keys: Vec<String>,
    /// Whether the imported server will be enabled in the global config.
    pub enabled: bool,
    /// False when the entry cannot be mapped to a valid TruongCode server config.
    pub importable: bool,
    /// True when the global config already has a server with this name; an
    /// explicit import of the selected row replaces that entry completely.
    pub replaces_existing: bool,
    /// Blocking reasons first, then advisory notices (unsupported fields).
    pub notices: Vec<String>,
}

/// Secret-free preview of one OpenCode `opencode.json`/`.jsonc` MCP import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpImportPreview {
    /// Opaque, single-use identity for this window and display owner.
    pub review_id: Uuid,
    /// Canonical absolute path of the regular file that was read.
    pub path: String,
    /// Basename of that file for compact display.
    pub file_name: String,
    /// Mapped server rows sorted by name.
    pub servers: Vec<McpImportServerPreview>,
    /// File-level notices (skipped keys, legacy/native conflicts, …).
    pub notices: Vec<String>,
}

/// Result of applying an explicit reviewed OpenCode MCP import (T29).
///
/// The apply is all-or-nothing: every selected name must exist in the file and
/// be importable, otherwise the whole command rejects and nothing is written.
/// The refreshed [`SettingsOverview`] is fetched separately with
/// `get_settings_overview` (so the apply response itself carries no server URLs
/// or secrets).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpImportApplyResult {
    /// Names written to `[mcp.servers.<name>]` (in the requested order).
    pub imported: Vec<String>,
    /// Subset of `imported` whose existing entry was replaced completely.
    pub replaced: Vec<String>,
}

/// One selectable reasoning variant in the composer's variant menu (T6.1).
///
/// `id` is what `set_reasoning_effort` accepts (`default`, `low`, `medium`,
/// `high`, `xhigh`, `max`); `label` is the human-facing name (`Default`,
/// `Low`, …, `XHigh`, `Max`). `default` maps to no explicit effort (`None`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasoningVariantDto {
    /// Wire/config id (`default` or a snake_case effort value; `xhigh` for XHigh).
    pub id: String,
    /// Display label (`Default`, `Low`, `Medium`, `High`, `XHigh`, `Max`).
    pub label: String,
}

/// Full selectable variant list for a catalog model: `Default` first, then the
/// model's supported efforts weakest → strongest. Non-reasoning models expose
/// just `Default` (the UI hides the variant control when `len <= 1`).
pub fn reasoning_variants(model: &ModelSpec) -> Vec<ReasoningVariantDto> {
    let mut variants = vec![ReasoningVariantDto {
        id: "default".to_owned(),
        label: "Default".to_owned(),
    }];
    variants.extend(
        model
            .reasoning_efforts()
            .into_iter()
            .map(|effort| ReasoningVariantDto {
                id: effort.as_str().to_owned(),
                label: effort.label().to_owned(),
            }),
    );
    variants
}

/// One entry of the loaded model catalog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelDto {
    /// Optional display metadata, never used to select a route.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<opencode_core::model::ModelRelease>,
    /// Whether cache tokens are included in the reported input count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_in_input: Option<bool>,
    /// Verified input capabilities at this model's configured endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_media: Option<opencode_core::InputMedia>,
    /// Only explicit tool support is sent. A missing field keeps legacy behavior.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_tools: Option<bool>,
    /// Rates are missing or unverified for this endpoint.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pricing_unknown: bool,
    /// True only when the registered native provider can opt in to Fast.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_fast: bool,
    /// Stable model id used by `set_model`.
    pub id: String,
    /// Provider id from the catalog.
    pub provider: String,
    /// Context window size in tokens.
    pub context_window: u32,
    /// Effective prompt ceiling for routes with an independent input limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_input: Option<u32>,
    /// Maximum output tokens.
    pub max_output: u32,
    /// Whether extended thinking/reasoning is supported.
    pub supports_thinking: bool,
    /// Whether prompt caching is supported.
    pub supports_caching: bool,
    /// The provider default followed by the active model's selectable levels.
    pub reasoning_variants: Vec<ReasoningVariantDto>,
    /// Input price in USD per million tokens.
    pub input_cost_per_mtok: f64,
    /// Output price in USD per million tokens.
    pub output_cost_per_mtok: f64,
}

impl From<&ModelSpec> for ModelDto {
    fn from(model: &ModelSpec) -> Self {
        Self {
            release: model.release.clone(),
            input_media: model.input_media.clone(),
            supports_tools: model.supports_tools,
            pricing_unknown: model.input_cost_per_mtok == 0.0 && model.output_cost_per_mtok == 0.0,
            cache_in_input: None,
            supports_fast: false,
            id: model.id.clone(),
            provider: model.provider.clone(),
            context_window: model.context_window,
            max_input: model.max_input.map(|_| model.input_window()),
            max_output: model.max_output,
            supports_thinking: model.supports_thinking,
            supports_caching: model.supports_caching,
            reasoning_variants: reasoning_variants(model),
            input_cost_per_mtok: model.input_cost_per_mtok,
            output_cost_per_mtok: model.output_cost_per_mtok,
        }
    }
}

/// Explicit one-shot confirmation. Kept out of defaults, drafts, custom
/// command overrides and session persistence.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FastTarget {
    pub session_id: Option<Uuid>,
    pub workspace: String,
    pub model_id: String,
    pub provider: String,
    pub agent: String,
    pub mode: AgentMode,
}

/// Automatic summary policy on the active session runner. Manual mode
/// has no trigger. The advertised maximum is kept on the catalog model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextPolicyDto {
    pub model_id: String,
    pub working_window: Option<u32>,
    pub trigger_tokens: Option<u32>,
}

/// A short-lived, desktop-only suggestion for the normal Move dialog.
/// No approval or capability to change a workspace is conveyed here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedMove {
    pub request_id: Uuid,
    pub session_id: Uuid,
    pub destination: String,
}

/// The rendered chat generation and catalog routes a picker choice refers to.
/// Neither field contains provider settings or credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PickerReceipt {
    pub owner: String,
    pub catalog: String,
}

/// Complete state of the active workspace.
///
/// Returned by `bootstrap`, `set_model` and `open_workspace`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceSnapshot {
    #[serde(default)]
    pub picker: Option<PickerReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_move: Option<ProposedMove>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_policy: Option<ContextPolicyDto>,
    /// Normalized (`/`) canonical workspace path (also the session workspace key).
    pub workspace_path: String,
    /// Chat model selected for Build, before a custom agent override.
    #[serde(default)]
    pub base_model_id: String,
    /// Effective model of the selected primary agent.
    pub model_id: String,
    /// Effective mode for the active session or the next created session.
    pub mode: AgentMode,
    /// T65: selected primary agent for the active session (or the pending
    /// selection for the next created session): `"build"` for the default
    /// agentic Build agent, otherwise the custom primary agent's name.
    #[serde(default = "default_agent_id")]
    pub agent: String,
    /// Public custom primary suggested for an untouched new draft.
    /// Missing for built-in modes and unavailable or private definitions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_agent: Option<String>,
    /// T65: loaded custom **primary** agents (`mode: primary` or `all`),
    /// sorted by name. Empty when there are no custom primaries — the composer
    /// agent picker and `⌘.` cycle are hidden/no-ops in that case. Build is
    /// implicit and never listed here.
    #[serde(default)]
    pub agents: Vec<CustomAgentSettingDto>,
    /// Current reasoning-effort selection for the active model (T6.1):
    /// `None` is the `Default` variant (no explicit effort sent to providers).
    pub reasoning_effort: Option<ReasoningEffort>,
    /// Selectable variants for the active model, `Default` first (same list as
    /// the matching `models[*].reasoning_variants`).
    pub reasoning_variants: Vec<ReasoningVariantDto>,
    /// `true` while a turn is running.
    pub busy: bool,
    /// In-memory identity of this primary turn when it accepts targeted
    /// steering. Null for drafts, workers, pending starts and stopping turns.
    #[serde(default)]
    pub steer_turn_id: Option<Uuid>,
    /// T56: session whose turn is currently running, or `None` when idle.
    /// May differ from `session` when another session is being viewed while
    /// the turn keeps running in the background (one running turn per
    /// workspace; no concurrent turns).
    #[serde(default)]
    pub running_session_id: Option<Uuid>,
    /// T70: every session whose turn is currently running (may span workspaces
    /// and models). `busy` reports the **displayed** session; this list drives
    /// the per-session running indicators, Inbox Working rows and tabs.
    #[serde(default)]
    pub running_session_ids: Vec<String>,
    /// (assistant message, tool call) for live, transferable bash commands.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub foreground_shells: Vec<(Uuid, String)>,
    /// Active session, or `None` before the first session exists.
    pub session: Option<SessionDto>,
    /// Sessions belonging to the active workspace, newest first.
    pub sessions: Vec<SessionDto>,
    /// Stored messages of the active session in display order.
    pub messages: Vec<MessageDto>,
    /// Every model in the loaded catalog.
    pub models: Vec<ModelDto>,
    /// Non-fatal startup warnings (for example skipped MCP servers).
    pub warnings: Vec<String>,
}

/// Active session plus its stored transcript.
///
/// Returned by `new_session` and `load_session`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionDetail {
    #[serde(default)]
    pub picker: Option<PickerReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_policy: Option<ContextPolicyDto>,
    /// Session metadata.
    pub session: SessionDto,
    /// Stored messages in display order (empty for a brand-new session).
    pub messages: Vec<MessageDto>,
    /// Effective model the next turn will use in this session. When the
    /// selected custom primary agent has a `model` override this reports the
    /// override's resolved catalog model (the session's own `model_id` in the
    /// database is untouched; switching back to Build restores it).
    pub model_id: String,
    /// Effective mode the next turn will use in this session.
    pub mode: AgentMode,
    /// T65: selected primary agent for this session: `"build"` by default,
    /// otherwise the persisted custom primary agent's name.
    #[serde(default = "default_agent_id")]
    pub agent: String,
    /// Current reasoning-effort variant for the effective model (T6.1);
    /// `None` is the Default variant. Lets the composer update its variant
    /// control when `load_session`/`new_session` switch models.
    pub reasoning_effort: Option<ReasoningEffort>,
    /// Selectable reasoning variants for the effective model, `Default` first.
    pub reasoning_variants: Vec<ReasoningVariantDto>,
    /// T56: `true` while a turn is running in this workspace (possibly in
    /// another session than the one loaded here).
    #[serde(default)]
    pub busy: bool,
    /// In-memory identity of this primary turn when it accepts targeted
    /// steering. Null for drafts, workers, pending starts and stopping turns.
    #[serde(default)]
    pub steer_turn_id: Option<Uuid>,
    /// T56: session whose turn is currently running, if any. Lets the
    /// frontend keep the running-tab indicator and the "turn is running in
    /// another session" notice accurate after `load_session`.
    #[serde(default)]
    pub running_session_id: Option<Uuid>,
    /// T70: every session whose turn is currently running (this detail's
    /// `busy` reports whether the loaded session itself is running).
    #[serde(default)]
    pub running_session_ids: Vec<String>,
    /// Live shell controls are reconstructed on return to a running session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub foreground_shells: Vec<(Uuid, String)>,
}

/// Result of `send_prompt`: the turn runs in the background and streams over
/// `"agent-event"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendPromptResult {
    /// In-memory identity of the accepted parent run. Never set for child
    /// commands, which return their idle parent's session id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<Uuid>,
    /// Session the prompt was persisted to.
    pub session_id: Uuid,
    /// Only present when this invocation created the root chat. A concurrent
    /// SessionCreated event alone cannot establish ownership of a draft.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_workspace: Option<String>,
    /// Exact creation time of the new root, shared with SessionCreated.
    /// The display must not invent a second generation during IPC delivery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_session_at: Option<i64>,
}

/// Result of `steer_prompt` (T55): the prompt was accepted by the running turn
/// and will be persisted at the next step boundary as a `Role::User` message
/// carrying `message_id`. The frontend uses that id for its optimistic
/// transcript entry and de-duplicates the later `steer_injected` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteerPromptResult {
    /// Session whose running turn accepted the steer.
    pub session_id: Uuid,
    /// Id the persisted steered user message will carry.
    pub message_id: Uuid,
}

/// Result of `undo_snapshot` / `redo_snapshot` (T58 added the stack depths).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoResult {
    /// Session whose snapshot was restored.
    pub session_id: Uuid,
    /// Snapshot that was restored: a persisted `snapshots` row for undo, or the
    /// in-memory hidden-Git redo point for redo.
    pub snapshot_id: Uuid,
    /// Workspace-relative files recorded in the restored snapshot.
    pub restored_files: Vec<String>,
    /// Persisted snapshots still available to undo after this step.
    pub undo_available: usize,
    /// Redo points still available to redo after this step (bounded to 10 and
    /// cleared by a new edit/turn).
    pub redo_available: usize,
}

/// One entry of the desktop composer's `/` command menu.
///
/// Built-in commands (`builtin: true`) carry no template; custom commands
/// loaded from `.opencode/commands/*.md` carry the Markdown body as
/// `template` so the composer can prefill the draft without sending.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposerCommand {
    /// Command name without the leading slash.
    pub name: String,
    /// One-line description shown in the popup.
    pub description: String,
    /// Optional argument hint from command frontmatter.
    pub hint: Option<String>,
    /// Prompt template body for custom commands; `None` for built-ins.
    pub template: Option<String>,
    /// T91: optional `agent` frontmatter value carried for the send/queue/steer
    /// boundary (the host re-validates it at send time).
    #[serde(default)]
    pub agent: Option<String>,
    /// T91: optional `model` frontmatter value carried for the send boundary.
    #[serde(default)]
    pub model: Option<String>,
    /// T91: `subtask` frontmatter boolean carried for the send boundary.
    #[serde(default)]
    pub subtask: bool,
    /// Whether the command is built in (as opposed to a workspace template).
    pub builtin: bool,
}

/// One loaded agent skill offered for `@` mention autocomplete (T33).
///
/// Built from the live runtime's loaded global + project skills (project
/// overrides a same-id global skill), sorted by id. `id` is the directory-name
/// skill id that the `skill` tool resolves and that `@<id>` mentions insert;
/// `path` is the source `SKILL.md` location, display-only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposerSkill {
    /// Stable skill id (skill directory name, e.g. `release-notes`).
    pub id: String,
    /// Display name from frontmatter `name` (falls back to the id).
    pub name: String,
    /// Optional one-line description from frontmatter.
    pub description: Option<String>,
    /// Configuration layer the skill came from: `"global"` or `"project"`.
    pub scope: String,
    /// Source `SKILL.md` path, normalized to `/` separators.
    pub path: String,
}

/// A literal skill token from the already listed, authorized MCP catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpSkillMention {
    pub id: String,
    pub server: String,
}

/// Display comparison only. No connection handle, capability or content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpSkillMentions {
    pub workspace_path: String,
    pub revision: Option<Uuid>,
    pub items: Vec<McpSkillMention>,
}

/// One declared argument of an MCP prompt exposed as a composer slash command (T57).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposerMcpPromptArgument {
    /// Argument name sent in `prompts/get` `arguments`.
    pub name: String,
    /// Optional server-provided description.
    pub description: Option<String>,
    /// True when the prompt declares the argument as required.
    pub required: bool,
}

/// One connected MCP prompt exposed as a composer slash command (T57).
///
/// `command` is the OpenCode-style `<sanitized server>:<sanitized prompt>` name
/// (unique across connected servers, without the leading `/`). Selecting the
/// prompt inserts `/command ` into the draft; positional arguments are parsed
/// against `arguments` and sent to `invoke_mcp_prompt`. Prompt results are
/// fetched on submit, never cached in the webview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposerMcpPrompt {
    /// Opaque identity of this live connection. Never save it with a draft.
    pub connection: uuid::Uuid,
    /// Slash command name without the leading `/`, e.g. `demo:review`.
    pub command: String,
    /// Configured MCP server name (lookup key for `invoke_mcp_prompt`).
    pub server: String,
    /// Original prompt name (lookup key for `invoke_mcp_prompt`).
    pub name: String,
    /// Optional display title from the server.
    pub title: Option<String>,
    /// One-line description shown in the composer popup.
    pub description: String,
    /// Declared arguments in server order.
    pub arguments: Vec<ComposerMcpPromptArgument>,
    /// Usage hint without the command name, e.g. `<topic> [style]`; `None` when the
    /// prompt takes no arguments.
    pub hint: Option<String>,
}

/// One rendered message of an MCP `prompts/get` result (T57).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpPromptMessageDto {
    /// `user` or `assistant`.
    pub role: String,
    /// Model-readable text (text/embedded text resource, or a media placeholder).
    pub content: String,
}

/// Result of `invoke_mcp_prompt` (T57): the rendered prompt ready to send.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpPromptResultDto {
    /// Configured server name.
    pub server: String,
    /// Original prompt name.
    pub name: String,
    /// Optional prompt title from the cached definition.
    pub title: Option<String>,
    /// Submission text: a `MCP prompt · server/prompt` source marker followed by the
    /// rendered messages (assistant messages prefixed `Assistant: `). The composer
    /// sends this as the next user prompt through the normal send/steer/queue path.
    pub text: String,
    /// Parsed messages in server order (never includes raw base64 payloads).
    pub messages: Vec<McpPromptMessageDto>,
    /// True when any message content was truncated at the size cap.
    pub truncated: bool,
}

/// Complete composer autocomplete payload returned by `get_composer_menu`:
/// slash commands, `@` workspace files (normalized relative paths), loaded
/// agent skills and connected MCP prompts (T57).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposerMenu {
    /// Built-in commands first, then custom `.opencode/commands` entries.
    pub commands: Vec<ComposerCommand>,
    /// Workspace files for `@` mentions, sorted and capped by the host.
    pub files: Vec<String>,
    /// Loaded global + project skills for `@` mentions, sorted by id.
    pub skills: Vec<ComposerSkill>,
    /// Connected MCP prompts exposed as `<server>:<prompt>` slash commands, sorted by
    /// server then prompt name. Empty when no server connected or advertises prompts.
    pub mcp_prompts: Vec<ComposerMcpPrompt>,
}

// ---------------------------------------------------------------------------
// T30 — session-wide Review (types live in `opencode-storage::review` so the
// snapshot manager can build them under its own lock; re-exported here as the
// desktop wire DTO).
// ---------------------------------------------------------------------------

pub use opencode_storage::review::{
    ReviewBaseline, ReviewFile, ReviewFileStatus, ReviewSource, ReviewTotals, SessionReview,
};

/// T92: result of `export_review_patch` — the final absolute `.patch` path plus
/// honest counters for the saved patch (text sections, binary markers,
/// truncated/omitted files). Field names stay `snake_case` on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewPatchExport {
    /// Final absolute path actually written (`.patch` appended when omitted).
    pub path: String,
    /// Bytes written.
    pub bytes: usize,
    /// File sections written (text diffs + binary markers).
    pub files: usize,
    /// Binary files represented by a `Binary files … differ` marker.
    pub binary: usize,
    /// Files flagged truncated by the review bounds (patch may not apply).
    pub truncated: usize,
    /// Files with no textual diff and no binary marker (omitted).
    pub skipped: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_core::event::{AgentEvent, TurnStopReason};
    use opencode_core::message::TokenUsage;
    use opencode_core::permission::{PermissionAction, PermissionDecision, PermissionRequest};
    use serde_json::json;

    fn sample_session() -> SessionRecord {
        SessionRecord {
            id: Uuid::parse_str("11111111-1111-4111-8111-111111111111").expect("uuid"),
            parent_id: Some(Uuid::parse_str("22222222-2222-4222-8222-222222222222").expect("uuid")),
            title: "Fix the build".to_owned(),
            workspace_path: "/work/demo".to_owned(),
            mode: AgentMode::Plan,
            model_id: "claude-sonnet-4-5".to_owned(),
            created_at: 1_700_000_000_000,
            updated_at: 1_700_000_001_000,
        }
    }

    #[test]
    fn session_dto_serializes_the_documented_fields() {
        let dto = SessionDto::from(&sample_session());
        let value = serde_json::to_value(&dto).expect("serialize session dto");
        assert_eq!(
            value,
            json!({
                "id": "11111111-1111-4111-8111-111111111111",
                "parent_id": "22222222-2222-4222-8222-222222222222",
                "title": "Fix the build",
                "mode": "plan",
                "model_id": "claude-sonnet-4-5",
                "created_at": 1700000000000_i64,
                "updated_at": 1700000001000_i64,
            })
        );
        assert!(value.get("workspace_path").is_none());
    }

    #[test]
    fn history_moves_large_public_text_and_files_and_retains_the_same_wire_shape() {
        let message = Message::new(
            Uuid::new_v4(),
            Role::User,
            vec![
                MessagePart::text("x".repeat(256 * 1024)),
                MessagePart::image("image/png", "b".repeat(1024 * 1024), None),
                MessagePart::document(
                    "application/pdf",
                    "c".repeat(2 * 1024 * 1024),
                    Some("file.pdf".to_owned()),
                ),
            ],
            8,
        );
        let pointers = |parts: &[MessagePart]| {
            parts
                .iter()
                .map(|part| match part {
                    MessagePart::Text { text } => text.as_ptr(),
                    MessagePart::Image { data, .. } | MessagePart::Document { data, .. } => {
                        data.as_ptr()
                    }
                    _ => panic!("unexpected part"),
                })
                .collect::<Vec<_>>()
        };
        let previous = pointers(&message.parts);
        let parts = message.parts.as_ptr();
        let expected = serde_json::to_vec(&MessageDto::from(&message)).unwrap();
        let display = MessageDto::with_previews(message, Default::default());
        assert_eq!(display.parts.as_ptr(), parts);
        assert_eq!(pointers(&display.parts), previous);
        assert!(serde_json::to_vec(&display).unwrap() == expected);
    }

    #[test]
    fn message_dto_keeps_the_frozen_part_tags() {
        let session_id = Uuid::parse_str("11111111-1111-4111-8111-111111111111").expect("uuid");
        let message = Message::new(
            session_id,
            Role::Assistant,
            vec![
                MessagePart::text("hello"),
                MessagePart::reasoning("thinking", Some("sig".to_owned())),
                MessagePart::tool_call("call_1", "read", json!({"path": "a.txt"})),
                MessagePart::tool_result("call_1", "read", "contents", false, false),
                MessagePart::image("image/png", "iVBORw0KGgo=", Some("red.png".to_owned())),
                MessagePart::compaction("summary", session_id),
                MessagePart::step_meta("test-model", 10, 5, 0, 0, 0.25),
            ],
            1_700_000_000_000,
        );
        let dto = MessageDto::from(&message);
        let value = serde_json::to_value(&dto).expect("serialize message dto");
        assert_eq!(value["role"], "assistant");
        assert_eq!(value["parts"][0], json!({"type": "text", "text": "hello"}));
        assert_eq!(
            value["parts"][1],
            json!({"type": "reasoning", "text": "thinking", "signature": "sig"})
        );
        assert_eq!(value["parts"][2]["type"], "tool_call");
        assert_eq!(value["parts"][2]["call_id"], "call_1");
        assert_eq!(value["parts"][3]["type"], "tool_result");
        assert_eq!(value["parts"][3]["is_error"], false);
        // Image parts are preserved verbatim in the transcript DTO (base64 +
        // display name) so `load_session` can re-render thumbnails.
        assert_eq!(
            value["parts"][4],
            json!({
                "type": "image",
                "media_type": "image/png",
                "data": "iVBORw0KGgo=",
                "name": "red.png"
            })
        );
        assert_eq!(value["parts"][5]["type"], "compaction");
        assert_eq!(value["parts"][6]["type"], "step_meta");
        assert_eq!(value["parts"][6]["cost_usd"], 0.25);

        let round_trip: MessageDto =
            serde_json::from_value(value).expect("deserialize message dto");
        assert_eq!(round_trip, dto);
    }

    #[test]
    fn model_dto_mirrors_the_catalog_entry() {
        let spec = ModelSpec {
            id: "cheap-model".to_owned(),
            provider: "anthropic".to_owned(),
            context_window: 100_000,
            max_input: None,
            max_output: 8_192,
            supports_thinking: true,
            reasoning_efforts: None,
            retired_replacement: None,
            input_media: None,
            supports_tools: None,
            release: None,
            edit_tools: None,
            supports_caching: true,
            input_cost_per_mtok: 0.5,
            output_cost_per_mtok: 1.0,
        };
        let value = serde_json::to_value(ModelDto::from(&spec)).expect("serialize model dto");
        assert_eq!(
            value,
            json!({
                "id": "cheap-model",
                "provider": "anthropic",
                "context_window": 100_000,
                "max_output": 8_192,
                "supports_thinking": true,
                "supports_caching": true,
                "reasoning_variants": [
                    {"id": "default", "label": "Default"},
                    {"id": "low", "label": "Low"},
                    {"id": "medium", "label": "Medium"},
                    {"id": "high", "label": "High"},
                    {"id": "xhigh", "label": "XHigh"},
                    {"id": "max", "label": "Max"},
                ],
                "input_cost_per_mtok": 0.5,
                "output_cost_per_mtok": 1.0,
            })
        );
        let mut capped = spec.clone();
        for (input, expected) in [(90_000, 90_000), (150_000, 100_000)] {
            capped.max_input = std::num::NonZeroU32::new(input);
            let mut bounded = value.clone();
            bounded["max_input"] = json!(expected);
            assert_eq!(
                serde_json::to_value(ModelDto::from(&capped)).unwrap(),
                bounded
            );
        }
        // Non-reasoning models (OpenAI, and any non-meta non-thinking model)
        // expose only Default, so the composer hides the variant control.
        let mut plain = spec.clone();
        plain.supports_thinking = false;
        plain.provider = "openai".to_owned();
        let plain_value = serde_json::to_value(ModelDto::from(&plain)).expect("plain model dto");
        assert_eq!(
            plain_value["reasoning_variants"],
            json!([{"id": "default", "label": "Default"}])
        );
        // Muse Ember (provider `meta`) is reasoning-capable even with
        // supports_thinking = false, so variants are still offered.
        let mut muse = spec.clone();
        muse.id = "muse-ember-1.1".to_owned();
        muse.provider = "meta".to_owned();
        muse.supports_thinking = false;
        let muse_value = serde_json::to_value(ModelDto::from(&muse)).expect("muse model dto");
        assert_eq!(
            muse_value["reasoning_variants"].as_array().map(Vec::len),
            Some(6)
        );
        assert_eq!(muse_value["reasoning_variants"][2]["id"], "medium");
        assert_eq!(muse_value["reasoning_variants"][5]["label"], "Max");
    }

    #[test]
    fn workspace_snapshot_round_trips_and_matches_the_ts_contract() {
        let session = SessionDto::from(&sample_session());
        let variants = reasoning_variants(&ModelSpec {
            id: "claude-sonnet-4-5".to_owned(),
            provider: "anthropic".to_owned(),
            context_window: 200_000,
            max_input: None,
            max_output: 16_384,
            supports_thinking: true,
            reasoning_efforts: None,
            retired_replacement: None,
            input_media: None,
            supports_tools: None,
            release: None,
            edit_tools: None,
            supports_caching: true,
            input_cost_per_mtok: 3.0,
            output_cost_per_mtok: 15.0,
        });
        let snapshot = WorkspaceSnapshot {
            picker: None,
            proposed_move: None,
            context_policy: None,
            base_model_id: "claude-sonnet-4-5".to_owned(),
            workspace_path: "/work/demo".to_owned(),
            model_id: "claude-sonnet-4-5".to_owned(),
            mode: AgentMode::Plan,
            agent: "build".to_owned(),
            default_agent: None,
            agents: Vec::new(),
            reasoning_effort: Some(ReasoningEffort::High),
            reasoning_variants: variants.clone(),
            busy: false,
            steer_turn_id: None,
            running_session_id: None,
            running_session_ids: Vec::new(),
            foreground_shells: Vec::new(),
            session: Some(session.clone()),
            sessions: vec![session],
            messages: Vec::new(),
            models: Vec::new(),
            warnings: vec!["MCP server `demo` was skipped".to_owned()],
        };
        let value = serde_json::to_value(&snapshot).expect("serialize snapshot");
        for key in [
            "workspace_path",
            "base_model_id",
            "model_id",
            "mode",
            "agent",
            "agents",
            "reasoning_effort",
            "reasoning_variants",
            "busy",
            "steer_turn_id",
            "running_session_id",
            "session",
            "sessions",
            "messages",
            "models",
            "warnings",
        ] {
            assert!(value.get(key).is_some(), "missing snapshot key `{key}`");
        }
        assert_eq!(value["reasoning_effort"], "high");
        assert!(value["running_session_id"].is_null());
        assert!(value["steer_turn_id"].is_null());
        assert_eq!(
            value["reasoning_variants"].as_array().map(Vec::len),
            Some(6)
        );
        assert_eq!(value["reasoning_variants"][0]["id"], "default");
        assert_eq!(value["reasoning_variants"][0]["label"], "Default");
        assert_eq!(value["reasoning_variants"][5]["id"], "max");
        // `Default` is represented as null, never a string.
        let mut default_snapshot = snapshot.clone();
        default_snapshot.reasoning_effort = None;
        let default_value = serde_json::to_value(&default_snapshot).expect("serialize default");
        assert!(default_value["reasoning_effort"].is_null());
        let round_trip: WorkspaceSnapshot =
            serde_json::from_value(value).expect("deserialize snapshot");
        assert_eq!(round_trip, snapshot);
    }

    #[test]
    fn command_results_serialize_as_documented() {
        let send = SendPromptResult {
            turn_id: None,
            session_id: Uuid::parse_str("11111111-1111-4111-8111-111111111111").expect("uuid"),
            created_workspace: None,
            created_session_at: None,
        };
        assert_eq!(
            serde_json::to_value(send).expect("serialize send result"),
            json!({"session_id": "11111111-1111-4111-8111-111111111111"})
        );

        let legacy: SendPromptResult = serde_json::from_value(json!({
            "session_id": "11111111-1111-4111-8111-111111111111", "created_workspace": "/workspace"
        }))
        .unwrap();
        assert_eq!(legacy.created_session_at, None);
        assert_eq!(legacy.turn_id, None);
        let first = SendPromptResult {
            created_session_at: Some(1234),
            ..legacy
        };
        assert_eq!(
            serde_json::to_value(first).unwrap(),
            json!({
                "session_id": "11111111-1111-4111-8111-111111111111", "created_workspace": "/workspace",
                "created_session_at": 1234
            })
        );

        let undo = UndoResult {
            session_id: Uuid::parse_str("11111111-1111-4111-8111-111111111111").expect("uuid"),
            snapshot_id: Uuid::parse_str("33333333-3333-4333-8333-333333333333").expect("uuid"),
            restored_files: vec!["src/main.rs".to_owned()],
            undo_available: 0,
            redo_available: 1,
        };
        assert_eq!(
            serde_json::to_value(undo).expect("serialize undo result"),
            json!({
                "session_id": "11111111-1111-4111-8111-111111111111",
                "snapshot_id": "33333333-3333-4333-8333-333333333333",
                "restored_files": ["src/main.rs"],
                "undo_available": 0,
                "redo_available": 1,
            })
        );
    }

    #[test]
    fn project_dto_serializes_the_documented_fields() {
        let dto = ProjectDto {
            path: "/work/tc-work".to_owned(),
            name: project_name("/work/tc-work"),
            session_count: 3,
            updated_at: 1_700_000_000_000,
        };
        let value = serde_json::to_value(&dto).expect("serialize project dto");
        assert_eq!(
            value,
            json!({
                "path": "/work/tc-work",
                "name": "tc-work",
                "session_count": 3,
                "updated_at": 1700000000000_i64,
            })
        );
        let round_trip: ProjectDto =
            serde_json::from_value(value).expect("deserialize project dto");
        assert_eq!(round_trip, dto);
    }

    #[test]
    fn session_export_serializes_metadata_workspace_and_messages() {
        let export = SessionExport {
            session: SessionDto::from(&sample_session()),
            workspace_path: "/work/demo".to_owned(),
            messages: vec![MessageDto::from(&Message {
                id: Uuid::parse_str("33333333-3333-4333-8333-333333333333").expect("uuid"),
                session_id: Uuid::parse_str("11111111-1111-4111-8111-111111111111").expect("uuid"),
                role: Role::Assistant,
                parts: vec![MessagePart::Text {
                    text: "Done.".to_owned(),
                }],
                created_at: 1_700_000_001_000,
            })],
        };
        let value = serde_json::to_value(&export).expect("serialize session export");
        assert_eq!(
            value["session"]["id"],
            "11111111-1111-4111-8111-111111111111"
        );
        assert_eq!(value["session"]["title"], "Fix the build");
        assert_eq!(value["workspace_path"], "/work/demo");
        assert_eq!(value["messages"][0]["role"], "assistant");
        assert_eq!(value["messages"][0]["parts"][0]["type"], "text");
        let pretty = serde_json::to_string_pretty(&export).expect("pretty export");
        assert!(pretty.contains("\n  \"session\": {"), "{pretty}");
        assert!(pretty.contains("\n  \"messages\": ["), "{pretty}");
        let round_trip: SessionExport =
            serde_json::from_str(&pretty).expect("deserialize session export");
        assert_eq!(round_trip, export);
    }

    #[test]
    fn home_overview_serializes_projects_and_cross_workspace_sessions() {
        let record = sample_session();
        let session = HomeSessionDto::from(&record);
        let value = serde_json::to_value(&session).expect("serialize home session");
        assert_eq!(
            value,
            json!({
                "id": "11111111-1111-4111-8111-111111111111",
                "parent_id": "22222222-2222-4222-8222-222222222222",
                "title": "Fix the build",
                "mode": "plan",
                "model_id": "claude-sonnet-4-5",
                "workspace_path": "/work/demo",
                "created_at": 1700000000000_i64,
                "updated_at": 1700000001000_i64,
            })
        );
        let overview = HomeOverview {
            page: None,
            workspace_path: "/work/demo".to_owned(),
            projects: vec![ProjectDto {
                path: "/work/demo".to_owned(),
                name: "demo".to_owned(),
                session_count: 2,
                updated_at: 1_700_000_001_000,
            }],
            sessions: vec![session],
            running_session_ids: Vec::new(),
        };
        let value = serde_json::to_value(&overview).expect("serialize home overview");
        assert_eq!(
            value,
            json!({
                "workspace_path": "/work/demo",
                "running_session_ids": [],
                "projects": [{
                    "path": "/work/demo",
                    "name": "demo",
                    "session_count": 2,
                    "updated_at": 1700000001000_i64,
                }],
                "sessions": [{
                    "id": "11111111-1111-4111-8111-111111111111",
                    "parent_id": "22222222-2222-4222-8222-222222222222",
                    "title": "Fix the build",
                    "mode": "plan",
                    "model_id": "claude-sonnet-4-5",
                    "workspace_path": "/work/demo",
                    "created_at": 1700000000000_i64,
                    "updated_at": 1700000001000_i64,
                }],
            })
        );
        let round_trip: HomeOverview =
            serde_json::from_value(value).expect("deserialize home overview");
        assert_eq!(round_trip, overview);
    }

    #[test]
    fn project_name_uses_the_final_path_component_and_keeps_roots() {
        assert_eq!(project_name("/work/tc-work"), "tc-work");
        assert_eq!(project_name("/work/tc-work/"), "tc-work");
        assert_eq!(project_name("C:\\work\\demo\\"), "demo");
        assert_eq!(project_name("/"), "/");
        assert_eq!(project_name("C:\\"), "C:\\");
        assert_eq!(project_name(""), "");
        assert_eq!(project_name("   "), "");
    }

    #[test]
    fn composer_menu_serializes_the_documented_fields() {
        let menu = ComposerMenu {
            commands: vec![
                ComposerCommand {
                    name: "plan".to_owned(),
                    description: "Switch to PLAN mode (read-only)".to_owned(),
                    hint: None,
                    template: None,
                    agent: None,
                    model: None,
                    subtask: false,
                    builtin: true,
                },
                ComposerCommand {
                    name: "review".to_owned(),
                    description: "Review the pending diff".to_owned(),
                    hint: Some("<focus>".to_owned()),
                    template: Some("Review this diff carefully: $ARGUMENTS".to_owned()),
                    agent: Some("reviewer2".to_owned()),
                    model: Some("muse-ember-1.1".to_owned()),
                    subtask: true,
                    builtin: false,
                },
            ],
            files: vec!["README.md".to_owned(), "src/main.rs".to_owned()],
            skills: vec![ComposerSkill {
                id: "release-notes".to_owned(),
                name: "Release Notes".to_owned(),
                description: Some("Write user-facing release notes.".to_owned()),
                scope: "project".to_owned(),
                path: "/work/demo/.opencode/skills/release-notes/SKILL.md".to_owned(),
            }],
            mcp_prompts: Vec::new(),
        };
        let value = serde_json::to_value(&menu).expect("serialize composer menu");
        assert_eq!(
            value,
            json!({
                "commands": [
                    {
                        "name": "plan",
                        "description": "Switch to PLAN mode (read-only)",
                        "hint": null,
                        "template": null,
                        "agent": null,
                        "model": null,
                        "subtask": false,
                        "builtin": true,
                    },
                    {
                        "name": "review",
                        "description": "Review the pending diff",
                        "hint": "<focus>",
                        "template": "Review this diff carefully: $ARGUMENTS",
                        "agent": "reviewer2",
                        "model": "muse-ember-1.1",
                        "subtask": true,
                        "builtin": false,
                    },
                ],
                "files": ["README.md", "src/main.rs"],
                "skills": [
                    {
                        "id": "release-notes",
                        "name": "Release Notes",
                        "description": "Write user-facing release notes.",
                        "scope": "project",
                        "path": "/work/demo/.opencode/skills/release-notes/SKILL.md",
                    },
                ],
                "mcp_prompts": [],
            })
        );
        let round_trip: ComposerMenu =
            serde_json::from_value(value).expect("deserialize composer menu");
        assert_eq!(round_trip, menu);
    }

    #[test]
    fn frozen_serde_values_keep_their_snake_case_wire_shape() {
        assert_eq!(
            serde_json::to_value(AgentMode::Build).expect("mode"),
            "build"
        );
        assert_eq!(serde_json::to_value(AgentMode::Plan).expect("mode"), "plan");
        assert_eq!(
            serde_json::to_value(PermissionDecision::AllowAlways).expect("decision"),
            "allow_always"
        );
        assert_eq!(
            serde_json::to_value(TurnStopReason::Completed).expect("reason"),
            "completed"
        );

        let request = PermissionRequest {
            id: Uuid::parse_str("44444444-4444-4444-8444-444444444444").expect("uuid"),
            session_id: Uuid::parse_str("11111111-1111-4111-8111-111111111111").expect("uuid"),
            action: PermissionAction::Edit,
            target: "/work/demo/a.txt".to_owned(),
            description: Some("write a file".to_owned()),
        };
        let requested = serde_json::to_value(AgentEvent::PermissionRequested { request })
            .expect("serialize permission event");
        assert_eq!(
            requested,
            json!({
                "type": "permission_requested",
                "request": {
                    "id": "44444444-4444-4444-8444-444444444444",
                    "session_id": "11111111-1111-4111-8111-111111111111",
                    "action": "edit",
                    "target": "/work/demo/a.txt",
                    "description": "write a file",
                },
            })
        );

        let finished = serde_json::to_value(AgentEvent::TurnFinished {
            session_id: Uuid::parse_str("11111111-1111-4111-8111-111111111111").expect("uuid"),
            steps: 2,
            reason: TurnStopReason::Completed,
        })
        .expect("serialize turn finished");
        assert_eq!(
            finished,
            json!({
                "type": "turn_finished",
                "session_id": "11111111-1111-4111-8111-111111111111",
                "steps": 2,
                "reason": "completed",
            })
        );

        let step = serde_json::to_value(AgentEvent::StepFinished {
            session_id: Uuid::parse_str("11111111-1111-4111-8111-111111111111").expect("uuid"),
            message_id: Uuid::parse_str("55555555-5555-4555-8555-555555555555").expect("uuid"),
            step: 1,
            model_id: "test-model".to_owned(),
            usage: TokenUsage {
                input_tokens: 10,
                output_tokens: 5,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
            },
            cost_usd: 0.125,
        })
        .expect("serialize step finished");
        assert_eq!(step["type"], "step_finished");
        assert_eq!(
            step["usage"],
            json!({
                "input_tokens": 10,
                "output_tokens": 5,
                "cache_read_tokens": 0,
                "cache_write_tokens": 0,
            })
        );
    }
}
