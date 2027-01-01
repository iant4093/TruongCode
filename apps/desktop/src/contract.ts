// Typed bridge to the in-process Rust runtime exposed by
// `apps/desktop/src-tauri` (T3.1). Every command is a thin `invoke` wrapper —
// all accounting, provider, tool, permission, session and snapshot logic lives
// in Rust. Keep this file as the single source of truth for the JS/Rust wire
// shapes when building the real UI (T3.2).
import { Channel, invoke } from '@tauri-apps/api/core';
import type { DisplayPrefs, SettingsWindowAction, SettingsWindowTab } from './lib/settingsWindow';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { getVersion } from '@tauri-apps/api/app';
import { isTauri } from './lib/tauri';
import { exactUntracked, unavailableUntracked, untrackedPath } from './lib/reviewUntracked';
import { committedReview, reviewRef, reviewUsesBase } from './lib/review';
import type { ImageMime } from './lib/attachments';
import { RECORDING_EXTENSIONS, type RecordingMime } from './lib/recordings';
import { captureJson, checkedCapture, type DiagnosticCapture } from './lib/diagnostics';
import type { DiagnosticFrame } from './lib/diagnosticHistory';
import { checkedReplay, replayJson } from './lib/diagnosticReplay';
import { checkedSupportLog, checkedSupportTicket, type SupportLogPreview } from './lib/supportLog';
import { normalizeUpdateFeed, normalizeUpdateProgress } from './lib/update';

/** The native recognizer only returns final text. Audio stays out of the webview. */
export type DictationEvent =
  | { type: 'ready' }
  | { type: 'finished'; text: string }
  | { type: 'failed'; message: string }
  | { type: 'cancelled' };

export function beginDictation(expectedWorkspace: string, receive: (event: DictationEvent) => void): Promise<string> {
  return invoke('begin_dictation', { expectedWorkspace, events: new Channel(receive) });
}

export function endDictation(id: string, cancel: boolean): Promise<void> {
  return invoke('end_dictation', { id, cancel });
}

/** Restore the existing workbench only. There are no OS-supplied arguments. */
export function revealNotifiedWorkbench(): Promise<void> {
  return invoke('reveal_notified_workbench');
}

/** Only the bounded count can leave the workbench. Zero clears the indicator. */
export async function setTaskbarAttention(count: number): Promise<void> {
  if (!Number.isSafeInteger(count) || count < 0 || count > 99) return;
  return invoke<void>('set_taskbar_attention', { count });
}

export interface ChatWindowTarget {
  sessionId: string;
  workspacePath: string;
  createdAt: number;
}

export interface ChatWindowMessage {
  id: string;
  role: 'user' | 'assistant';
  text: string;
  clipped: boolean;
}

export interface ChatWindowSnapshot {
  session_id: string;
  created_at: number;
  title: string;
  model_id: string;
  mode: AgentMode;
  busy: boolean;
  truncated: boolean;
  messages: ChatWindowMessage[];
  /** One use, bound to the host's current window, chat and execution settings. */
  send_token?: string | null;
  /** Optional custom primary. Mode and model above are the effective route. */
  agent?: string;
}

export interface NewWindowSource {
  source: QueueTarget;
  mode: AgentMode;
}

/** Create a separate primary. The host chooses its id and applies new-chat defaults. */
export function newChatWindow({ source, mode }: NewWindowSource): Promise<SessionDto> {
  return invoke('new_chat_window', { source, mode });
}

/** Only the workbench can open a window, and only for its displayed primary. */
export function openChatWindow({ sessionId, workspacePath, createdAt }: ChatWindowTarget): Promise<void> {
  return invoke('open_chat_window', { sessionId, workspacePath, createdAt });
}

/** Only the workbench receives close notices. An exact Undo passes
 * its opaque receipt. The palette leaves selection to the native history. */
export function listenChatWindowHistory(
  name: 'chat-window-closed' | 'chat-window-reopened',
  receive: (payload: unknown) => void,
): Promise<UnlistenFn> {
  return listen<unknown>(name, (event) => receive(event.payload), { target: 'main' });
}

export function reopenChatWindow(receipt?: string): Promise<void> {
  return invoke('reopen_chat_window', receipt === undefined ? {} : { receipt });
}

/** All child calls are scoped by the native caller label. Notifications carry
 * no content, and a child can never choose or switch its session ID. */
export function subscribeChatWindow(receive: (signal: unknown) => void): Promise<ChatWindowSnapshot> {
  return invoke('subscribe_chat_window', { updates: new Channel(receive) });
}

export function readChatWindow(): Promise<ChatWindowSnapshot> {
  return invoke('read_chat_window');
}

export function chatWindowPrompt(token: string, text: string): Promise<void> {
  return invoke('chat_window_prompt', { token, text });
}

export function chatWindowControl(
  control: 'drag' | 'minimize' | 'toggleMaximize' | 'isMaximized' | 'close' | 'workbench' |
    { request: string; choice: 'review' | 'keep' | 'discard' },
): Promise<boolean> {
  return invoke('chat_window_control', { control });
}

/** Main owns the preferences. The native singleton gets only the display subset. */
export function openSettingsWindow(
  tab: SettingsWindowTab, preferences: DisplayPrefs, receive: (action: unknown) => void,
): Promise<void> {
  return invoke('open_settings_window', { tab, preferences, actions: new Channel(receive) });
}

export function syncSettingsWindow(preferences: DisplayPrefs): Promise<void> {
  return invoke('sync_settings_window', { preferences });
}

/** Dedicated settings window only. No generic event listeners or window ids. */
export function subscribeSettingsWindow(receive: (update: unknown) => void): Promise<void> {
  return invoke('subscribe_settings_window', { updates: new Channel(receive) });
}

export function settingsWindowAction(action: SettingsWindowAction): Promise<void> {
  return invoke('settings_window_action', { action });
}

export function settingsWindowControl(
  control: 'drag' | 'minimize' | 'toggleMaximize' | 'isMaximized' | 'close',
): Promise<boolean> {
  return invoke('settings_window_control', { control });
}

/** Tauri event name carrying every `AgentEvent` emitted by the runtime event bus. */
export const AGENT_EVENT_NAME = 'agent-event';

/** T43: Tauri event emitted (main webview only) when the agent asks a question. */
export const QUESTION_ASKED_EVENT_NAME = 'question-asked';
/** T43: Tauri event emitted when a pending question is answered/skipped/cancelled. */
export const QUESTION_RESOLVED_EVENT_NAME = 'question-resolved';

/** T111: Tauri event emitted (main webview only) when the agent requests a secret. */
export const SECRET_REQUESTED_EVENT_NAME = 'secret-requested';
/** T111: Tauri event emitted when a pending secret request is saved/skipped/cancelled. */
export const SECRET_RESOLVED_EVENT_NAME = 'secret-resolved';

/** Tauri event name carrying native updater download progress (T3.3). */
export const UPDATE_PROGRESS_EVENT_NAME = 'desktop-update-progress';

/**
 * T67: Tauri event emitted (main webview only) when an MCP OAuth sign-in
 * changes state (`pending` → `authorized` / `error`). Secret-free.
 */
export const MCP_AUTH_CHANGED_EVENT_NAME = 'mcp-auth-changed';

/**
 * T87: Tauri event emitted (main webview only) when a connected MCP server's
 * catalog changes: a `notifications/…/list_changed` refresh was applied, a
 * `resources/updated` notification arrived, or a resource subscription changed.
 * Secret-free: server name, change kind, generation and optionally the URI.
 */
export const MCP_CATALOG_CHANGED_EVENT_NAME = 'mcp-catalog-changed';

// ---------------------------------------------------------------------------
// Core serde values (snake_case, matching `opencode-core`)
// ---------------------------------------------------------------------------

export type AgentMode = 'build' | 'plan' | 'explore';

/**
 * Reasoning-effort values on the wire/config (snake_case; `xhigh`/`max` match
 * OpenAI's `reasoning_effort` spelling). `Default` is represented by `null`.
 */
export type ReasoningEffort = 'minimal' | 'low' | 'medium' | 'high' | 'xhigh' | 'max' | 'persistent';

/** Variant id accepted by `set_reasoning_effort` (`default` = no explicit effort). */
export type ReasoningVariantId = 'default' | ReasoningEffort;

/** One selectable reasoning variant (T6.1): `Default` first, then Low–Max. */
export interface ReasoningVariant {
  id: ReasoningVariantId;
  /** Human label: `Default`, `Low`, `Medium`, `High`, `XHigh`, `Max`, `Persistent`. */
  label: string;
}
export type PermissionAction =
  | 'read'
  | 'edit'
  | 'glob'
  | 'grep'
  | 'shell'
  | 'webfetch'
  | 'subagent'
  | 'mcp'
  | 'browser';
export type PermissionDecision = 'allow' | 'allow_always' | 'deny';
export type TurnStopReason = 'completed' | 'max_steps' | 'cancelled' | 'error';
export type DiagnosticSeverity = 'error' | 'warning' | 'information' | 'hint';
export type TodoStatus = 'pending' | 'in_progress' | 'completed' | 'cancelled';
export type Role = 'system' | 'user' | 'assistant' | 'tool';

export interface TokenUsage {
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
}

/** Local input estimates for the fitted request. Never reported or billed tokens. */
export interface ContextEstimate {
  instructions: number;
  tool_definitions: number;
  conversation: number;
  tool_inputs: number;
  file_results: number;
  worker_results: number;
  /** The host omits these disjoint counts when zero. Older estimates
   * include them in conversation or other tool results. */
  reasoning?: number;
  shell_results?: number;
  web_results?: number;
  skill_results?: number;
  resource_results?: number;
  tool_results: number;
  media: number;
  summaries: number;
}

export interface PermissionRequest {
  id: string;
  session_id: string;
  action: PermissionAction;
  target: string;
  description?: string;
}

export interface LspDiagnostic {
  path: string;
  line: number;
  column: number;
  severity: DiagnosticSeverity;
  message: string;
  source?: string;
  code?: string;
}

export interface TodoItem {
  id: string;
  content: string;
  status: TodoStatus;
}

/**
 * One image attached to a tool result (T75). `data` is raw base64 without a
 * `data:` URL prefix; `name` is a display filename hint only. Mirrors
 * `opencode_core::message::ToolResultImage`; the host validates MIME type,
 * base64, bytes and count before persisting, and the UI only builds data URLs
 * for the four allowlisted image MIME types.
 */
export interface ToolResultImage {
  media_type: string;
  data: string;
  name?: string;
}

export type MessagePart =
  | { type: 'text'; text: string }
  | { type: 'reasoning'; text: string; signature?: string }
  | { type: 'tool_call'; call_id: string; name: string; arguments: unknown }
  | {
      type: 'tool_result';
      call_id: string;
      name: string;
      output: string;
      is_error: boolean;
      /** Native cancellation is also an error for provider compatibility. */
      cancelled?: boolean;
      /** A foreground Bash process can exit nonzero on a successful tool call. */
      exit_code?: number;
      truncated: boolean;
      /** T75: additive image attachments; omitted by the host when empty. */
      images?: ToolResultImage[];
    }
  | {
      /** User-supplied image attachment (raw base64 + MIME, filename hint). */
      type: 'image';
      media_type: string;
      data: string;
      name?: string;
    }
  | {
      /**
       * T115: user-supplied PDF document attachment (raw base64 + MIME,
       * filename hint). `media_type` is always `application/pdf`; bytes are
       * only ever carried in `data`, never rendered as text.
       */
      type: 'document';
      media_type: string;
      data: string;
      name?: string;
    }
  | {
      type: 'recording';
      media_type: RecordingMime;
      name?: string;
      /** Ordinary history includes metadata and an exact-content proof only. */
      size?: number;
      sha256?: string;
      /** Present only on an explicit request to restore a draft. */
      data?: string;
    }
  | { type: 'compaction'; summary: string; compacted_up_to_message_id: string }
  | {
      type: 'step_meta';
      model_id: string;
      input_tokens: number;
      output_tokens: number;
      cache_read_tokens: number;
      cache_write_tokens: number;
      cost_usd: number;
    };

/**
 * One image attachment sent with `send_prompt` (T34). `data` is raw base64
 * without a `data:` URL prefix; `name` is a display filename hint, never a
 * path. Kept separate from the DOM `File` so staging helpers stay pure.
 */
export interface ImageAttachmentInput {
  media_type: string;
  name?: string | null;
  data: string;
}

/**
 * Result of `read_image_attachment` for a dialog-selected image file: already
 * validated by the host (type, signature, regular file, size cap) and ready to
 * stage in the composer.
 */
export interface ReadImageAttachment {
  media_type: string;
  name: string;
  data: string;
  /** Raw decoded byte count. */
  size: number;
}

/**
 * One PDF document attachment sent with `send_prompt` (T115). `data` is raw
 * base64 without a `data:` URL prefix; `media_type` is always
 * `application/pdf`; `name` is a display filename hint, never a path.
 */
export interface DocumentAttachmentInput {
  media_type: 'application/pdf';
  name?: string | null;
  data: string;
}

export interface RecordingAttachmentInput {
  media_type: RecordingMime;
  name?: string | null;
  data: string;
}

export interface RecordingDetails {
  media_type: RecordingMime;
  name: string;
  size: number;
}

export interface ReadRecordingAttachment extends RecordingDetails {
  data: string;
}

/** Local context is literal UTF-8 text. No paths or base64 decoding. */
export interface LocalContextInput {
  media_type: 'text/plain' | 'text/x-directory-list';
  name: string;
  data: string;
}

export interface ReadLocalContext extends LocalContextInput {
  /** Exact byte length of the UTF-8 data. */
  size: number;
}

export type AttachmentInput = ImageAttachmentInput | DocumentAttachmentInput | RecordingAttachmentInput | LocalContextInput;

export interface RequestDraftTarget {
  workspace: string;
  session_id: string;
  session_created_at: number;
  message_id: string;
  message_created_at: number;
}

/** Read one stored request for an explicit edit. Never resolves paths. */
export function readUserDraft(target: RequestDraftTarget): Promise<MessageDto> {
  return invoke<MessageDto>('read_user_draft', { target });
}

/** The native picker owns the selection, file access and owner checks. */
export function pickLocalContext(
  workspacePath: string, sessionId: string | null, directory: boolean,
): Promise<ReadLocalContext | null> {
  return invoke<ReadLocalContext | null>('pick_local_context', { workspacePath, sessionId, directory });
}

export interface WorkspaceContextTarget {
  workspace: string;
  session_id: string | null;
  path: string;
  lines: string | null;
}

export interface WorkspaceContextPreview {
  ticket: string;
  path: string;
  lines: string | null;
  file: ReadLocalContext;
}

/** Only an explicit review of a live workspace file suggestion may request
 * contents. The host owns file identity, read permissions and revalidation. */
export function previewWorkspaceContext(target: WorkspaceContextTarget): Promise<WorkspaceContextPreview> {
  return invoke('preview_workspace_context', { target });
}

export function attachWorkspaceContext(ticket: string): Promise<ReadLocalContext> {
  return invoke('attach_workspace_context', { ticket });
}

export function discardWorkspaceContext(ticket: string): Promise<void> {
  return invoke('discard_workspace_context', { ticket });
}

/** Local references expose names only. Native code owns roots and paths. */
export interface LocalReference {
  name: string;
  scope: 'global' | 'project';
  description: string | null;
}

export interface LocalReferenceList {
  references: LocalReference[];
  omitted: number;
}

export function listLocalReferences(workspacePath: string, sessionId: string | null): Promise<LocalReferenceList> {
  return invoke<LocalReferenceList>('list_local_references', { workspacePath, sessionId });
}

/** Only the native chooser can supply a folder. The ticket pins the reviewed configuration. */
export interface ReferenceManagement extends LocalReferenceList {
  ticket: string;
  removable: string[];
}

export function getReferenceManagement(
  workspacePath: string, sessionId: string | null,
): Promise<ReferenceManagement> {
  return invoke<ReferenceManagement>('get_reference_management', { workspacePath, sessionId });
}

export function addGlobalReference(
  workspacePath: string, sessionId: string | null, ticket: string, name: string,
): Promise<ReferenceManagement | null> {
  return invoke<ReferenceManagement | null>('add_global_reference', { workspacePath, sessionId, ticket, name });
}

export function removeGlobalReference(
  workspacePath: string, sessionId: string | null, ticket: string, name: string,
): Promise<ReferenceManagement> {
  return invoke<ReferenceManagement>('remove_global_reference', { workspacePath, sessionId, ticket, name });
}

export function pickLocalReference(
  workspacePath: string, sessionId: string | null, name: string,
  expectedScope: LocalReference['scope'] | null, directory: boolean, lineRange?: string,
): Promise<ReadLocalContext | null> {
  return invoke<ReadLocalContext | null>('pick_local_reference', {
    workspacePath, sessionId, name, expectedScope, directory,
    ...(lineRange === undefined ? {} : { lineRange }),
  });
}

/**
 * Result of `read_pdf_attachment` for a dialog-selected PDF file: already
 * validated by the host (PDF signature, regular file, size cap) and ready to
 * stage in the composer.
 */
export interface ReadPdfAttachment {
  media_type: 'application/pdf';
  name: string;
  data: string;
  /** Raw decoded byte count. */
  size: number;
}

// ---------------------------------------------------------------------------
// DTOs returned by the desktop host (`src-tauri/src/dto.rs`)
// ---------------------------------------------------------------------------

/** At the time of the copy. Message ids belong to the original transcript. */
export interface ForkOriginDto {
  session_id: string;
  copied_messages: number;
  boundary: { type: 'before' | 'through'; message_id: string } | { type: 'empty' };
}

export interface SessionDto {
  /** A workspace-local fork, independent of worker ownership. */
  fork_origin?: ForkOriginDto | null;
  id: string;
  parent_id: string | null;
  title: string;
  mode: AgentMode;
  model_id: string;
  created_at: number;
  updated_at: number;
}

/**
 * One top-level session in the cross-workspace Home / Search lists (T5.1).
 *
 * Carries its workspace path so a row can be opened from any project without
 * loading that project's session list first.
 */
export interface HomeSession {
  id: string;
  /** Always null today (top-level only); kept for future subagent rows. */
  parent_id: string | null;
  title: string;
  mode: AgentMode;
  model_id: string;
  /** Normalized (`/`) canonical workspace path this session belongs to. */
  workspace_path: string;
  created_at: number;
  updated_at: number;
}

/** Content-free identity for a saved chat outside the recent session list. */
export interface ClosedChatOwner {
  id: string;
  workspace_path: string;
  created_at: number;
}

/** One destination under the exact same profile, scope and primary history. */
export interface HomePageAnchor {
  offset: number;
  stamp: string;
}

/** Global or project-scoped Home overview returned by `get_home_overview`. */
export interface HomeOverview {
  /** Normalized canonical path of the active workspace. */
  workspace_path: string;
  /** Used projects (active first), or only the requested available project. */
  projects: ProjectDto[];
  /** Recent top-level sessions across listed projects, newest first (max 200). */
  sessions: HomeSession[];
  /** Adjacent metadata pages before visibility filters, omitted for a single page. */
  page?: {
    offset: number;
    stamp: string;
    newer?: HomePageAnchor;
    older?: HomePageAnchor;
    /** Only when the first global page is the complete first page of one project. */
    project_older?: HomePageAnchor;
  };
  /** Running sessions, restricted to the returned rows for a scoped lookup. */
  running_session_ids?: string[];
}

/**
 * T24 full-text session search (`search_sessions`): matching title and
 * transcript content across every visible project.
 */
export type SearchSource = 'title' | 'message' | 'tool';

/**
 * One highlight span inside a snippet `text`. Offsets are half-open **UTF-16
 * code units** (what `String.prototype.slice` uses), always on character
 * boundaries, so rendering can split the plain text safely with React text
 * segments — never HTML.
 */
export interface SearchHighlight {
  start: number;
  end: number;
}

/** Plain-text match context for a session search hit. */
export interface SessionSearchSnippet {
  /** Which content matched: the title, message text or tool content. */
  source: SearchSource;
  /** Only ordinary prompt or reply text has a visible message target. */
  message_id?: string;
  /** Sanitized plain text (markdown markers/control chars stripped, ≤160 chars). */
  text: string;
  /** Query highlights in `text` (UTF-16 offsets, ascending, disjoint). */
  highlights: SearchHighlight[];
}

/**
 * One ranked session hit from `search_sessions`. Flat on the wire
 * (`#[serde(flatten)]`), so it is directly usable as a `HomeSession` row.
 * `match_count`/source counts are capped at 999 by the host; matches include
 * all archive states unless the caller supplies visibility filters.
 */
export interface SessionSearchHit extends HomeSession {
  /** Total non-overlapping matches across title, message and tool content. */
  match_count: number;
  title_matches: number;
  message_matches: number;
  tool_matches: number;
  /** Up to two best snippets (title match first, then transcript order). */
  snippets: SessionSearchSnippet[];
  /** Ranking score consistent with the host order (title tier > match count > recency). */
  score: number;
}

/**
 * One recent project (workspace) in the project switcher (T4.1).
 *
 * Derived by the host from every persisted session grouped by workspace path,
 * plus the active workspace. `session_count` counts top-level sessions only;
 * `updated_at` is the newest session update in that workspace (epoch ms).
 */
export interface ProjectDto {
  /** Normalized (`/`) canonical workspace path; also the grouping key. */
  path: string;
  /** Display name: the final path component (for example `tc-work`). */
  name: string;
  /** Number of top-level sessions in the workspace (subagent children excluded). */
  session_count: number;
  /** Most recent session update in the workspace, Unix epoch milliseconds. */
  updated_at: number;
}

/** T89: a move target is either a project root or a Git worktree. */
export type MoveTargetKind = 'root' | 'worktree';

/**
 * T89: one valid target workspace for `moveSession` (from
 * `move_session_targets`). Paths are canonical and `/`-separated; `is_current`
 * marks the moved session's own workspace (shown as `Current`, never
 * selectable) and `is_active` marks the workspace currently open in the app.
 */
export interface MoveTargetLocation {
  path: string;
  /** Final path component (for example `workspace` or `fix-login`). */
  name: string;
  kind: MoveTargetKind;
  /** Checked-out branch for a worktree; `null` for non-Git roots/detached. */
  branch: string | null;
  is_current: boolean;
  is_active: boolean;
}

/** T89: one project group in the move dialog — root plus its worktrees. */
export interface MoveTargetGroup {
  /** Canonical project path (repository primary checkout or standalone root). */
  project_path: string;
  project_name: string;
  /** True when this group contains the session's current workspace. */
  is_current: boolean;
  /** True when this group contains the app's open workspace. */
  is_active: boolean;
  locations: MoveTargetLocation[];
}

/** T89: response of `move_session_targets` — every valid target for a session. */
export interface MoveTargets {
  session_id: string;
  /** The moved session's current workspace (normalized canonical path). */
  workspace_path: string;
  groups: MoveTargetGroup[];
  /** Non-fatal worktree-listing problems; the dialog shows these with Retry. */
  warnings?: string[];
}

/**
 * T37: one Git worktree of the active workspace's repository (`list_worktrees`
 * / `create_worktree`). Paths are canonical absolute paths with `/` separators.
 */
export interface WorktreeInfo {
  /** Final path component (for example `main` or `fix-login`). */
  name: string;
  /** Canonical absolute path (`/` separators) for `open_worktree` or `remove_worktree`. */
  path: string;
  /** Short branch name (`main`, `truongcode/fix-login`), or `null` when detached. */
  branch: string | null;
  /** Full HEAD commit id, when Git reported one. */
  head: string | null;
  /** True for the repository's primary checkout. */
  is_main: boolean;
  /** True for the checkout containing the active workspace. */
  is_current: boolean;
  detached: boolean;
  /** Locked with `git worktree lock`; removal refuses until unlocked. */
  locked: boolean;
  /** Git reports the folder as missing/stale (prunable). */
  prunable: boolean;
}

/**
 * T37 worktree inventory for the active repository. `worktrees` lists the main
 * checkout first, then the remaining worktrees in Git order; `branches` are the
 * local branches usable as a create base.
 */
export interface WorktreeList {
  /** Single-use native inventory receipt. A path by itself never authorizes a checkout switch. */
  review_id?: string;
  /** Separate one-use create review. A switch receipt cannot approve a
   * checkout at a different commit or run a project's startup script. */
  creation?: { id: string; head: string; branches: [string, string][]; startup: string };
  repo_root: string;
  repo_name: string;
  /** App-managed parent folder for new worktrees (`${data_dir}/worktrees/<repo-hash>`). */
  worktrees_dir: string;
  branches: string[];
  worktrees: WorktreeInfo[];
}

/** T48: outcome token of the one-shot worktree startup script run. */
export type WorktreeStartupStatus = 'skipped' | 'ok' | 'failed' | 'timeout';

/**
 * T48: result of the one-shot startup script that runs inside a new worktree
 * right after `git worktree add`. A failed/timed-out script never removes the
 * worktree, so this is reported alongside the created row instead of as an error.
 */
export interface WorktreeStartupResult {
  /** `skipped` when no valid non-empty script is configured. */
  status: WorktreeStartupStatus;
  /** Shell exit code when available (`null` when skipped, timed out or signalled). */
  exit_code: number | null;
  /** Wall time of the script run in milliseconds (`0` when skipped). */
  duration_ms: number;
  /** Tail of combined stdout/stderr, capped by the host (64 KiB). */
  output: string;
  /** True when earlier output was dropped to keep the tail bounded. */
  truncated: boolean;
}

/**
 * T48: `create_worktree` response — the new worktree row (unchanged T37 shape)
 * plus the startup script outcome.
 */
export interface WorktreeCreateResult {
  worktree: WorktreeInfo;
  startup: WorktreeStartupResult;
}

/**
 * T48: project-level worktree settings for the active repository. Stored as
 * `[worktree] startup` in the primary checkout's `opencode.toml`; the base
 * repository is used even when the active workspace is a linked worktree.
 */
export interface WorktreeSettings {
  /** Stored startup script, exactly as saved; empty when none is configured. */
  startup: string;
  /** Project config file that stores it (base repository's `opencode.toml`). */
  config_path: string;
}

export interface MessageDto {
  id: string;
  session_id: string;
  role: Role;
  parts: MessagePart[];
  created_at: number;
  /** Local status of an unanswered user prompt, excluded from transfers. */
  prompt_failure?: 'access_denied' | 'rate_limited' | 'rejected' | 'connection' | 'failed';
  /** Desktop transcript only. An explicit empty list withholds saved diffs. */
  tool_changes?: Array<{ message_id: string; result_id: string; call_id: string; name: string; diff: string }>;
}

/** Optional limits for this exact route. Missing fields leave legacy catalogs
 * unrestricted within the normal attachment caps. An empty images list
 * explicitly forbids images. Limits include the boundary itself. */
export interface InputMedia {
  images?: ImageMime[];
  pdf?: 'native' | 'parsed' | 'gateway' | 'unsupported';
  max_images?: number;
  max_encoded_image_bytes?: number;
  /** Unlike legacy image routes, recordings require explicit support. */
  recordings?: 'audio' | 'audio_video' | null;
}

export interface ContextPolicy {
  model_id: string;
  working_window: number | null;
  trigger_tokens: number | null;
}

export interface ModelDto {
  /** Optional provider-scoped display metadata. Never a routing identifier. */
  release?: { name: string; released: string; family?: string };
  supports_tools?: boolean | null;
  /** A zero in a cost field may instead mean an unpublished price. */
  pricing_unknown?: boolean;
  /** The provider counts cache tokens within its input total. */
  cache_in_input?: boolean;
  input_media?: InputMedia;
  supports_fast?: boolean;
  id: string;
  provider: string;
  context_window: number;
  /** Optional catalog cap for the prompt alone. Context includes the reply. */
  max_input?: number;
  max_output: number;
  supports_thinking: boolean;
  supports_caching: boolean;
  /**
   * Selectable reasoning variants, `Default` first (T6.1). Non-reasoning
   * models (for example GPT-4.1) expose only `Default`; Anthropic
   * extended-thinking models and Muse Ember add Low–Max.
   */
  reasoning_variants: ReasoningVariant[];
  input_cost_per_mtok: number;
  output_cost_per_mtok: number;
}

/** Full workspace state returned by `bootstrap`, `set_model` and `open_workspace`. */
export interface ProposedMove {
  request_id: string;
  session_id: string;
  destination: string;
}

/** Opaque native review of the displayed chat and available routing choices. */
export interface PickerReceipt {
  owner: string;
  catalog: string;
}

export interface WorkspaceSnapshot {
  /** Omitted by older hosts. Null means the display needs a fresh snapshot. */
  picker?: PickerReceipt | null;
  /** Exact steerable run in the displayed chat. Absent only on older hosts. */
  steer_turn_id?: string | null;
  /** Present on desktop refresh only for a completed, reviewed proposal. */
  proposed_move?: ProposedMove;
  context_policy?: ContextPolicy;
  /** Normalized (`/`) canonical workspace path used as the session/approval key. */
  workspace_path: string;
  /** Currently selected model id. */
  model_id: string;
  /** Model before primary agent overrides, including an unsent chat. */
  base_model_id?: string;
  /** Effective agent mode for the active/next session. */
  mode: AgentMode;
  /**
   * T65: selected primary agent for the active session (or the pending
   * selection for the next chat created on send): `'build'` for the default
   * agentic Build agent, otherwise a loaded custom primary agent's name.
   * Optional for tolerant consumption of older/partial snapshots; the host
   * always sends it and `stateFromSnapshot` defaults missing values to Build.
   */
  agent?: string;
  /** Visible trusted primary for a fresh thread. Build on older hosts. */
  default_agent?: string | null;
  /**
   * T65: loaded custom **primary** agents (`mode: 'primary'` or `'all'`),
   * sorted by name. Empty when there are no custom primaries — the composer
   * agent picker is hidden and `⌘.` / `⇧⌘.` are no-ops. Build is implicit and
   * never listed here. Optional for older/partial snapshots (defaults to `[]`).
   */
  agents?: AgentOption[];
  /** Current reasoning variant for the active model; `null` = Default. */
  reasoning_effort: ReasoningEffort | null;
  /** Selectable variants for the active model, `Default` first. */
  reasoning_variants: ReasoningVariant[];
  /** T70: true when the **displayed** session owns a running turn. */
  busy: boolean;
  /**
   * T56/T70: legacy single id — the displayed session's id when `busy`, else
   * the first running session (stable order), else null. New code uses
   * `running_session_ids`.
   */
  running_session_id: string | null;
  /** T70: every session currently running a turn (may span workspaces/models). */
  running_session_ids?: string[];
  /** Transferable bash calls in this session, keyed by assistant message and call. */
  foreground_shells?: [string, string][];
  /** Active session, or null before the first session exists. */
  session: SessionDto | null;
  /** Top-level and child sessions belonging to the active workspace, newest first. */
  sessions: SessionDto[];
  /** Stored messages of the active session, in display order. */
  messages: MessageDto[];
  /** Every model in the loaded catalog. */
  models: ModelDto[];
  /** Non-fatal startup warnings (for example MCP servers that failed to connect). */
  warnings: string[];
}

/** Returned by `new_session` and `load_session`. */
export interface SessionDetail {
  picker?: PickerReceipt | null;
  steer_turn_id?: string | null;
  context_policy?: ContextPolicy;
  session: SessionDto;
  messages: MessageDto[];
  /** Effective model used for the next turn in this session. */
  model_id: string;
  /** Effective mode used for the next turn in this session. */
  mode: AgentMode;
  /**
   * T65: selected primary agent for this session: `'build'` by default,
   * otherwise the persisted custom primary agent's name. The chat's own model
   * stays in `session.model_id`; `model_id` above reports the custom override
   * when one is effective. Optional for tolerant consumption of older/partial
   * details; the host always sends it.
   */
  agent?: string;
  /** Current reasoning variant for the effective model (T6.1); null = Default. */
  reasoning_effort: ReasoningEffort | null;
  /** Selectable reasoning variants for the effective model, Default first. */
  reasoning_variants: ReasoningVariant[];
  /** T70: true when this loaded session owns a running turn. */
  busy: boolean;
  /** T56/T70: legacy single id — displayed session if busy, else first running. */
  running_session_id: string | null;
  /** T70: every session currently running a turn. */
  running_session_ids?: string[];
  foreground_shells?: [string, string][];
}

/** Returned by `send_prompt`; the turn runs in the background and streams over `agent-event`. */
export interface SendPromptResult {
  /** In-memory run identity. Absent on older hosts and child commands. */
  turn_id?: string;
  session_id: string;
  /** Present only when this send created the root chat in this workspace. */
  created_workspace?: string;
  /** Exact persisted creation time. Older hosts omit this field. */
  created_session_at?: number;
}

/**
 * T55: returned by `steer_prompt`; the prompt is queued on the running turn
 * and injected at the next step boundary. `message_id` is the id the persisted
 * user message will carry (also emitted on `steer_injected` when it is saved).
 */
export interface SteerPromptResult {
  session_id: string;
  message_id: string;
}

export interface SteerOwner {
  workspace_path: string;
  session_id: string;
  created_at: number;
}

export interface SteerTurn extends SteerOwner {
  turn_id: string;
}

/** Returned by `undo_snapshot` / `redo_snapshot` (T58 added stack depths). */
export interface UndoResult {
  session_id: string;
  /** Persisted snapshot restored (undo) or the ephemeral redo point (redo). */
  snapshot_id: string;
  restored_files: string[];
  /** Persisted snapshots still available to undo after this step. */
  undo_available: number;
  /** Redo points still available after this step (bounded to 10, cleared by new edits/turns). */
  redo_available: number;
}

// ---------------------------------------------------------------------------
// T30 — session-wide Review (`review_session`)
// ---------------------------------------------------------------------------

/** Change status of one reviewed file, relative to the compared baseline. */
export type ReviewFileStatus = 'added' | 'modified' | 'deleted' | 'renamed';

/**
 * T68: which comparison a review describes.
 *
 * - `session` — the original T30 snapshot review (earliest snapshot → workspace,
 *   scoped to the paths the session recorded).
 * - `uncommitted` — the Git working tree (staged + unstaged + untracked) vs `HEAD`.
 * - `branch` — the Git working tree vs the merge base of a base ref and `HEAD`
 *   (committed branch changes plus current uncommitted work).
 * - `committed` — only changes between the merge base and HEAD.
 */
export type ReviewSource = 'session' | 'uncommitted' | 'branch' | 'committed';

/** Baseline metadata: the earliest snapshot row of the reviewed session. */
export interface ReviewBaseline {
  snapshot_id: string;
  /** Unix epoch milliseconds of the baseline snapshot. */
  created_at: number;
  /** Total snapshot rows the session has. */
  snapshots: number;
}

/** One changed file plus its bounded unified diff (read-only). */
export interface ReviewFile {
  /** Workspace-relative path with `/` separators. */
  path: string;
  status: ReviewFileStatus;
  /** T68: original path for a Git-detected rename/copy; omitted otherwise. */
  old_path?: string | null;
  additions: number;
  deletions: number;
  /** Unified patch; empty for binary files or when omitted by a bound. */
  diff: string;
  /** True for Git-detected binary files (no diff text is sent). */
  binary: boolean;
  /** True when this file's patch hit a size, line or total bound. */
  truncated: boolean;
}

/** Aggregate counts across the returned files. */
export interface ReviewTotals {
  files: number;
  additions: number;
  deletions: number;
  /** True when any file, line, count or total bound was hit. */
  truncated: boolean;
}

/** Returned by `review_session` / `review_changes`: baseline + changed files + totals. */
export interface SessionReview {
  /** Exact patches where the session preview hides line endings. An empty
   * value marks a patch omitted by the normal size or line limits. */
  line_ending_patches?: Readonly<Record<string, string>>;
  /** In-memory display approval, never persisted or passed to a model. */
  review_ticket?: string;
  /** Present only for a paged whole review. The page number is one-based. */
  page?: { number: number; has_more: boolean };
  session_id: string;
  baseline: ReviewBaseline | null;
  files: ReviewFile[];
  totals: ReviewTotals;
  /**
   * T68 additive source metadata. Older payloads/mocks omit these fields, so
   * consumers default to the T30 session review (`source: 'session'`, no Git).
   */
  source?: ReviewSource;
  /** Base ref label for Branch or Committed comparisons. */
  base?: string | null;
  /** Human scope label from the current review. */
  label?: string | null;
  /** Current branch of the reviewed workspace's Git repo, when known. */
  current_branch?: string | null;
  /** Candidate bases for both comparisons (auto base first). */
  bases?: string[];
  /** Whether the reviewed workspace is a Git repository with a working tree. */
  is_git?: boolean;
  /**
   * T102: true when the host produced this review with
   * `git diff --ignore-all-space` (`-w`). Only the Git sources
   * (`uncommitted`, `branch`, `committed`) support it. The `session` snapshot source always
   * reports false. Older payloads/mocks omit the field → treated as false.
   */
  ignore_whitespace?: boolean;
}

/**
 * T92: result of `export_review_patch`: the final absolute `.patch` path plus
 * honest counters for the saved patch (text sections, binary markers,
 * truncated/omitted files). The host re-reads the review from the live source
 * and assembles/writes the patch itself; the frontend only chooses the path.
 */
export interface ReviewPatchExport {
  /** Final absolute path actually written (`.patch` appended when omitted). */
  path: string;
  /** Bytes written. */
  bytes: number;
  /** Patch sections written (text diffs + binary markers). */
  files: number;
  /** Binary files represented by a `Binary files … differ` marker. */
  binary: number;
  /** Files flagged truncated by the review bounds (patch may not apply). */
  truncated: number;
  /** Files with no textual diff and no binary marker (omitted). */
  skipped: number;
}

// ---------------------------------------------------------------------------
// Desktop composer menu + `/compact` (T3.7) — `get_composer_menu` / `compact_now`
// ---------------------------------------------------------------------------

/** One slash-command entry: a host built-in or a `.opencode/commands/*.md` template. */
export interface ComposerCommand {
  /** Command name without the leading slash. */
  name: string;
  /** One-line description shown in the composer popup. */
  description: string;
  /** Optional argument hint from command frontmatter. */
  hint: string | null;
  /** Prompt template body for custom commands; null for built-ins. */
  template: string | null;
  /**
   * T91: optional `agent` frontmatter value carried for the send/queue/steer
   * boundary (`build`/`plan`, a custom primary, or a subagent with `subtask`).
   * Optional for tolerant consumption of older/partial menus.
   */
  agent?: string | null;
  /** T91: optional catalog `model` frontmatter value. */
  model?: string | null;
  /** T91: `subtask` frontmatter boolean (run the expanded prompt as a child task). */
  subtask?: boolean;
  /** True for built-in commands, false for workspace command templates. */
  builtin: boolean;
  /**
   * T57: client-only marker for an MCP prompt row. Present only on rows derived
   * from `ComposerMenu.mcp_prompts`; never sent by the host and never part of
   * `.opencode/commands` templates.
   */
  mcp?: ComposerMcpPrompt;
}

/**
 * One loaded agent skill offered for `@` mention autocomplete (T33).
 *
 * Built from the live runtime's loaded global + project skills (project
 * overrides a same-id global skill), sorted by id. `id` is the skill
 * directory name that the `skill` tool resolves and that selecting the row
 * inserts as `@<id>`; `path` is the source `SKILL.md` location (display only).
 */
export interface ComposerSkill {
  /** Stable skill id (skill directory name, e.g. `release-notes`). */
  id: string;
  /** Display name from frontmatter `name` (falls back to the id). */
  name: string;
  /** Optional one-line description from frontmatter. */
  description: string | null;
  /** Configuration layer the skill came from. */
  scope: 'global' | 'project';
  /** Source `SKILL.md` path, normalized to `/` separators (display only). */
  path: string;
}

/** Inert, filtered display rows. The revision compares two listings and
 * does not grant access to skill contents or resources. */
export interface McpSkillMentions {
  workspace_path: string;
  revision: string | null;
  items: { id: string; server: string }[];
}

/** One declared argument of an MCP prompt (T57). */
export interface ComposerMcpPromptArgument {
  /** Argument name sent in `prompts/get` `arguments`. */
  name: string;
  /** Optional server-provided description. */
  description: string | null;
  /** True when the prompt declares the argument as required. */
  required: boolean;
}

/**
 * One connected MCP prompt exposed as a composer slash command (T57).
 *
 * `command` is the OpenCode-style `<sanitized server>:<sanitized prompt>` name
 * without the leading `/`; selecting the row inserts `/command ` into the
 * draft. Positional arguments (`/command arg1 "arg two"`) are parsed against
 * `arguments` and `invoke_mcp_prompt` fetches the rendered prompt on submit.
 */
export interface ComposerMcpPrompt {
  /** Live client ID assigned by the host. Never persisted with the draft. */
  connection: string;
  /** Slash command name without the leading `/`, e.g. `demo:review`. */
  command: string;
  /** Configured MCP server name (lookup key for `invoke_mcp_prompt`). */
  server: string;
  /** Original prompt name (lookup key for `invoke_mcp_prompt`). */
  name: string;
  /** Optional display title from the server. */
  title: string | null;
  /** One-line description shown in the composer popup. */
  description: string;
  /** Declared arguments in server order. */
  arguments: ComposerMcpPromptArgument[];
  /** Usage hint without the command name, e.g. `<topic> [style]`; null when none. */
  hint: string | null;
}

/** One rendered message of an MCP `prompts/get` result (T57). */
export interface McpPromptMessage {
  /** `user` or `assistant`. */
  role: 'user' | 'assistant';
  /** Model-readable text (text/embedded text resource, or a media placeholder). */
  content: string;
}

/** Result of `invoke_mcp_prompt`: the rendered prompt ready to send (T57). */
export interface McpPromptResult {
  /** Configured server name. */
  server: string;
  /** Original prompt name. */
  name: string;
  /** Optional prompt title from the cached definition. */
  title: string | null;
  /** `MCP prompt · server/prompt` marker followed by the rendered messages. */
  text: string;
  /** Parsed messages in server order (never raw base64 payloads). */
  messages: McpPromptMessage[];
  /** True when any message content was truncated at the size cap. */
  truncated: boolean;
}

/**
 * Composer autocomplete payload: slash commands, `@` workspace files, loaded
 * skills and connected MCP prompts (T57).
 */
export interface ComposerMenu {
  /** Built-in commands first, then custom `.opencode/commands` entries. */
  commands: ComposerCommand[];
  /** Normalized workspace-relative file paths, sorted and capped by the host. */
  files: string[];
  /** Loaded global + project skills for `@` mentions, sorted by id (T33). */
  skills: ComposerSkill[];
  /** Connected MCP prompts exposed as `<server>:<prompt>` slash commands (T57). */
  mcp_prompts: ComposerMcpPrompt[];
}

// ---------------------------------------------------------------------------
// Guided first-run setup (T3.6) — `get_setup_info` / `complete_setup`
// ---------------------------------------------------------------------------

/** Where a provider's API key currently comes from. Environment wins. */
export type KeySource = 'environment' | 'stored' | 'missing';

/** One model offered by a provider in the onboarding model picker. */
export interface SetupModel {
  /** Actual model name for a saved custom gateway alias. */
  remote_id?: string;
  supports_tools?: boolean | null;
  input_media?: InputMedia;
  id: string;
  label: string;
  context_window: number;
  /** Absent when the route has no separate catalog input limit. */
  max_input?: number;
  /** True when the model exposes reasoning variants (badge in the picker). */
  reasoning: boolean;
  /** True for zero-cost free models (Free badge in onboarding; T16). */
  free?: boolean;
}

/** Structured rejection before any setup writes. Model IDs are local. */
export interface GatewayReplacement {
  type: 'gateway_replacement';
  provider: string;
  endpointChanged: boolean;
  removedIds: string[];
  remappedIds: string[];
  review: string;
}

/** One provider card / connect page in the onboarding flow. */
export interface SetupProvider {
  id: string;
  /** Opaque native binding for the reviewed route. Never a label or a key. */
  route_revision?: string;
  label: string;
  description: string;
  /** Provider env var consulted before the auth file, e.g. `ANTHROPIC_API_KEY`. */
  env_var: string;
  /** When set, this route cannot use keys saved on this device. */
  env_only?: boolean;
  key_source: KeySource;
  /** Console page for creating a key, when known. */
  key_url: string | null;
  key_placeholder: string;
  /** First catalog model for this provider; the default selection. */
  recommended_model: string;
  models: SetupModel[];
  /** False for key-optional providers: custom local endpoints and the bundled
   * OpenCode free-models gateway (public key fallback, T16). */
  key_required: boolean;
  /** True for user-defined custom providers from the user model catalog. */
  custom: boolean;
  /** Native verified support for an anonymous catalog on this connected provider. */
  public_models?: boolean;
}

/**
 * Returned by `get_setup_info`. Works before the runtime starts (startup
 * failed) and while it is running; malformed config/auth rejects with a clean
 * string that the onboarding fallback card renders.
 */
export interface SetupInfo {
  /** Native spelling to show and send back when selecting a workspace. */
  workspace_path: string;
  /** Same project key as bootstrap. Older hosts only return the native path. */
  workspace_key?: string;
  configured_model: string | null;
  preferred_provider: string | null;
  providers: SetupProvider[];
}

/** Explicitly reviewed gateway capabilities for one remote model ID. */
export interface CustomModelSettings {
  id: string;
  contextWindow?: number | null;
  /** Exact reported prompt capacity. The effective limit also respects total context. */
  maxInput?: number | null;
  maxOutput?: number | null;
  tools?: boolean | null;
  vision?: boolean | null;
  pdf?: boolean | null;
  reasoning?: boolean | null;
  efforts?: ReasoningEffort[] | null;
}

/**
 * Custom OpenAI-compatible provider saved into the user model catalog (T7).
 * `id` is a lowercase slug that must not collide with a bundled provider; the
 * first model becomes the default. The base URL must be http/https (localhost
 * allowed); `apiKey` may be omitted for local servers (a local placeholder key
 * is stored so keyless endpoints work through the normal auth path).
 */
export interface CustomProviderInput {
  /** Returned by a native replacement review, only after explicit consent. */
  confirmReplace?: string;
  id: string;
  baseUrl: string;
  /** Inference only. Model discovery always starts at the base URL. */
  api?: { protocol: 'chat_completions' | 'responses'; path: string };
  apiKey: string | null;
  modelIds: string[];
  /** Default 128000 tokens when omitted. */
  contextWindow?: number | null;
  modelSettings?: CustomModelSettings[];
}

/** One read-only gateway lookup. The host only uses a key supplied here. */
export interface DiscoveryRequest {
  baseUrl: string;
  format: 'openai' | 'litellm' | 'lmstudio' | 'ollama';
  apiKey: string | null;
}

export interface DiscoveredModel {
  id: string;
  upstream: string | null;
  contextWindow: number | null;
  maxInput?: number | null;
  maxOutput: number | null;
  tools: boolean | null;
  vision: boolean | null;
  pdf: boolean | null;
  reasoning: boolean | null;
  efforts: ReasoningEffort[] | null;
  inputCostPerMtok: number | null;
  outputCostPerMtok: number | null;
}

/** One selectable, tool-capable route. id is the exact remote model name. */
export interface ProviderModelCandidate extends DiscoveredModel {
  localId: string;
}

export interface ProviderModelReview {
  review_id: string;
  provider: string;
  models: ProviderModelCandidate[];
  omitted: number;
}

export interface ProviderModelResult {
  added_model_id: string;
  setup: SetupInfo;
  models: ModelDto[];
}

export interface DiscoveryPreview {
  source: 'models' | 'model_info' | 'fallback' | 'lmstudio' | 'ollama';
  models: DiscoveredModel[];
  omitted: number;
}

/** Arguments for `complete_setup` (Tauri camelCase JS keys; responses stay snake_case). */
export interface CompleteSetupArgs {
  provider: string;
  routeRevision?: string;
  model: string;
  /** New key to save; `null` reuses a detected environment or stored key. */
  apiKey: string | null;
  workspace: string;
  /** Present only when saving a custom OpenAI-compatible provider (T7). */
  customProvider?: CustomProviderInput | null;
}

// ---------------------------------------------------------------------------
// Desktop update feed (native updater, T3.3)
// ---------------------------------------------------------------------------

/**
 * Result of `check_update_feed`. An unreachable or unusable release feed is
 * reported as `available: false` plus an explanatory `notes` string rather
 * than a rejection; the command may still reject with a string on unexpected
 * host failures, which the UI handles separately.
 */
export interface UpdateFeedStatus {
  available: boolean;
  /** Newer release version when an update is available; otherwise null. */
  version: string | null;
  /** Release notes when available, or the explanation for an unavailable feed. */
  notes: string | null;
}

/** Payload of the `desktop-update-progress` event emitted while downloading. */
export interface UpdateProgress {
  /** Bytes downloaded so far. */
  downloaded: number;
  /** Total asset size in bytes, or null when the feed published no length. */
  total: number | null;
  /** True once the download is complete and the host moves on to installing. */
  finished: boolean;
}

// ---------------------------------------------------------------------------
// `agent-event` payloads (internally tagged by `type`, exactly `AgentEvent`)
// ---------------------------------------------------------------------------

export type AgentEvent =
  | {
      type: 'session_created';
      session_id: string;
      parent_id: string | null;
      title: string;
      workspace_path: string;
      mode: AgentMode;
      model_id: string;
      created_at: number;
    }
  | {
      /** A reviewed action in another primary chat. Never adopts a local draft. */
      type: 'session_handoff';
      session_id: string;
      source_session_id: string;
      title: string;
      workspace_path: string;
      mode: AgentMode;
      model_id: string;
      created_at: number;
      /** Missing on older hosts and blank creations. */
      message_id?: string | null;
      /** Null for a newly created chat. A string is a saved user prompt. */
      prompt: string | null;
    }
  | {
      /** A persisted human prompt from a paired device or independent chat window. */
      type: 'external_prompt';
      session_id: string;
      message_id: string;
      workspace_path: string;
      text: string;
    }
  | {
      type: 'session_updated';
      session_id: string;
      title?: string;
      updated_at: number;
    }
  | { type: 'text_delta'; session_id: string; message_id: string; delta: string }
  | { type: 'reasoning_delta'; session_id: string; message_id: string; delta: string }
  | {
      type: 'tool_call_started';
      session_id: string;
      message_id: string;
      call_id: string;
      name: string;
      arguments: unknown;
    }
  | { type: 'tool_call_progress'; session_id: string; call_id: string; delta: string }
  | {
      type: 'tool_call_completed';
      session_id: string;
      message_id: string;
      call_id: string;
      name: string;
      output: string;
      is_error: boolean;
      cancelled?: boolean;
      /** Mirrors the optional saved tool_result field. */
      exit_code?: number;
      truncated: boolean;
      diff?: string;
      /** T75: additive tool-result images for live rendering; omitted when empty. */
      images?: ToolResultImage[];
    }
  | { type: 'permission_requested'; request: PermissionRequest }
  | {
      type: 'permission_resolved';
      request_id: string;
      decision: PermissionDecision;
    }
  | {
      type: 'diagnostics_updated';
      session_id: string;
      path: string;
      diagnostics: LspDiagnostic[];
    }
  | {
      type: 'context_compacted';
      session_id: string;
      summary: string;
      compacted_up_to_message_id: string;
    }
  | { type: 'todo_list_updated'; session_id: string; todos: TodoItem[] }
  | {
      type: 'steer_injected';
      session_id: string;
      message_id: string;
      text: string;
    }
  | {
      type: 'tool_input_progress';
      session_id: string;
      message_id: string;
      pending_calls: number;
      argument_bytes: number;
    }
  | {
      type: 'provider_retry';
      session_id: string;
      message_id: string;
      attempt: number;
      delay_ms: number;
      status: number | null;
    }
  | {
      type: 'context_estimated';
      session_id: string;
      message_id: string;
      estimate: ContextEstimate;
    }
  | {
      type: 'step_finished';
      session_id: string;
      message_id: string;
      step: number;
      model_id: string;
      usage: TokenUsage;
      cost_usd: number;
    }
  | {
      type: 'turn_finished';
      session_id: string;
      steps: number;
      reason: TurnStopReason;
    }
  | {
      type: 'error';
      session_id: string | null;
      message: string;
      fatal: boolean;
    };


// ---------------------------------------------------------------------------
// T43 — structured agent questions (`question` tool → dock → answers)
// ---------------------------------------------------------------------------

/** One selectable option of a question. */
export interface QuestionOption {
  label: string;
  description?: string;
}

/**
 * One question the agent asked. Mirrors OpenCode's `Question.Prompt` shape
 * (`question`, `header`, `options`, `multiple`) plus `custom`, which allows the
 * free-form "Other…" answer (backend default `true`).
 */
export interface QuestionPrompt {
  question: string;
  header?: string;
  options: QuestionOption[];
  multiple: boolean;
  custom: boolean;
}

/** One answer submitted for a question (0-based option indices + optional custom text). */
export interface QuestionAnswerInput {
  selected: number[];
  custom?: string | null;
}

/** A pending question returned by `pending_questions` and the `question-asked` event. */
export interface PendingQuestion {
  id: string;
  /** Bound by the desktop broker. Never infer a recipient from question text. */
  mcp?: { server: string; tool: string; transport: 'stdio' | 'streamable_http' };
  /** Session that asked (a child session id for an Explore subagent question). */
  session_id: string;
  /** Tool call id waiting for this answer. */
  call_id: string;
  questions: QuestionPrompt[];
  /** Unix epoch milliseconds. */
  created_at: number;
}

/** Why a pending question was cleared. */
export type QuestionResolution = 'answered' | 'skipped' | 'cancelled';

/** Payload of the `question-resolved` event / return value of the question commands. */
export interface QuestionResolvedEvent {
  id: string;
  status: QuestionResolution;
}

// ---------------------------------------------------------------------------
// T111 — masked, write-only `request_secret` prompts. Metadata only: no value
// ever appears in a pending request, a resolved event or any command result.
// ---------------------------------------------------------------------------

/** A pending masked secret request from `pending_secret_requests` / `secret-requested`. */
export interface PendingSecretRequest {
  id: string;
  /** Session that asked (a child session id for a subagent request). */
  session_id: string;
  /** Tool call id waiting for the value. */
  call_id: string;
  /** Uppercase environment variable name (metadata, never a value). */
  name: string;
  /** Optional one-line reason shown in the modal (max 240 chars). */
  reason?: string;
  /** Scope the model requested; the user can switch it before saving. */
  scope: EnvSecretScope;
  /** Unix epoch milliseconds. */
  created_at: number;
}

/** Why a pending secret request was cleared. */
export type SecretRequestResolution = 'set' | 'skipped' | 'cancelled';

/** Payload of the `secret-resolved` event / return value of the secret commands. */
export interface SecretRequestResolvedEvent {
  id: string;
  status: SecretRequestResolution;
  name: string;
  scope: EnvSecretScope;
}

// ---------------------------------------------------------------------------
// Commands. Tauri renames snake_case Rust arguments to camelCase JS keys by
// default: `session_id` → `sessionId`, `request_id` → `requestId`,
// `model_id` → `modelId`. Returned payloads use snake_case fields.
// ---------------------------------------------------------------------------

export function bootstrap(): Promise<WorkspaceSnapshot> {
  return invoke<WorkspaceSnapshot>('bootstrap');
}

/** Rebuild just the selected display from disk. Running background turns keep their own runtime. */
export function reloadWorkspace(target: EffortTarget): Promise<WorkspaceSnapshot> {
  return invoke<WorkspaceSnapshot>('reload_workspace', { target });
}

/**
 * Start a turn. Refused with a clean error while another turn is running.
 *
 * `attachments` is optional and omitted from the invoke payload when absent or
 * empty, so existing text-only callers send the exact same `{ prompt }` shape.
 */
export function sendPrompt(
  prompt: string,
  attachments?: readonly AttachmentInput[],
  overrides?: CommandOverrides | null,
  fast?: FastTarget | null,
  queueTarget?: QueueTarget,
  displayTarget?: QueueTarget,
): Promise<SendPromptResult> {
  const payload: Record<string, unknown> = { prompt };
  if (queueTarget) payload.queueTarget = queueTarget;
  if (displayTarget) payload.displayTarget = displayTarget;
  if (fast) payload.fast = fast;
  if (attachments && attachments.length > 0) payload.attachments = attachments;
  // T91: only a typed custom command with execution frontmatter adds the
  // optional override. Destination checks apply independently of the command.
  if (overrides !== undefined && overrides !== null) payload.overrides = overrides;
  return invoke<SendPromptResult>(
    'send_prompt',
    payload,
  );
}

/** A single foreground follow-up. The host requires the exact completed
 * turn, its displayed route and a nonempty tray, even for a files-only send. */
export interface QueuedFileRequest extends SteerTurn {
  model: string;
  agent: string;
  mode: AgentMode;
  prompt: string;
  attachments: AttachmentInput[];
}

export function sendQueuedFiles(request: QueuedFileRequest): Promise<SendPromptResult> {
  return invoke<SendPromptResult>('send_queued_files', { request });
}

/** Immutable destination selected by the composer at submit or enqueue time. */
export type QueueTarget =
  | { kind: 'draft'; workspace: string }
  | { kind: 'chat'; workspace: string; sessionId: string; createdAt: number };

/** User confirmation for one direct send. Never persisted with a draft. */
export interface FastTarget {
  sessionId: string | null;
  workspace: string;
  modelId: string;
  provider: string;
  agent: string;
  mode: AgentMode;
}

/**
 * T70: start a turn in an explicit session **without switching the displayed
 * session** (per-session queue auto-drain for a hidden session). Rejects with
 * the cap error (`Too many turns are running (max 4)...`) or when that session
 * already has a running/starting turn. Text only.
 */
export function sendPromptToSession(
  sessionId: string,
  prompt: string,
  overrides?: CommandOverrides | null,
  queueTarget?: Extract<QueueTarget, { kind: 'chat' }>,
): Promise<SendPromptResult> {
  return invoke<SendPromptResult>('send_prompt_to_session', {
    sessionId, prompt,
    ...(overrides ? { overrides } : {}),
    ...(queueTarget ? { queueTarget } : {}),
  });
}

/**
 * T55: steer the running turn. Resolves with the id the steered user message
 * will carry once injected at the next step boundary; rejects with a clean
 * message (`No turn is running.`, `The turn is already stopping.`,
 * `No steps remain in this turn; queue this prompt as a follow-up instead.`,
 * or a validation error) when the prompt could not be steered. Text-only.
 */
export function steerPrompt(prompt: string, sessionId?: string): Promise<SteerPromptResult> {
  // T78: an optional `sessionId` steers that session's running turn (background
  // or displayed) without switching the display; omitted keeps the exact
  // pre-T78 `{ prompt }` payload.
  return invoke<SteerPromptResult>(
    'steer_prompt',
    sessionId === undefined ? { prompt } : { prompt, sessionId },
  );
}

/** Recover the run for a displayed chat started by an event, never on submit. */
export function currentSteerTurn(request: SteerOwner): Promise<string | null> {
  return invoke<string | null>('current_steer_turn', { request });
}

export function steerActiveTurn(target: SteerTurn, prompt: string): Promise<SteerPromptResult> {
  return invoke<SteerPromptResult>('steer_active_turn', { request: { ...target, prompt } });
}

/** Only the displayed primary run may withdraw its own unclaimed receipt. */
export function withdrawActiveSteer(target: SteerTurn, messageId: string): Promise<boolean> {
  return invoke<boolean>('withdraw_active_steer', {
    request: {
      workspace_path: target.workspace_path, session_id: target.session_id, created_at: target.created_at,
      turn_id: target.turn_id, message_id: messageId,
    },
  });
}

/** One exact delivery check when a finished run's injection event was missed. */
export function queuedSteerDelivered(owner: SteerOwner, messageId: string, prompt: string): Promise<boolean | null> {
  return invoke<boolean | null>('queued_steer_delivered', {
    request: {
      workspace_path: owner.workspace_path, session_id: owner.session_id, created_at: owner.created_at,
      message_id: messageId, prompt,
    },
  });
}

/**
 * T78: steer the running turn of `sessionId` (background or displayed) using
 * the dedicated command. Same T55 validation/caps/next-step injection as
 * `steerPrompt`; idle/unknown targets reject with `No turn is running in this
 * session.` and the displayed session never changes. API only — the desktop
 * UI exposes background Stop, not background Steer.
 */
export function steerSessionPrompt(
  sessionId: string,
  prompt: string,
): Promise<SteerPromptResult> {
  return invoke<SteerPromptResult>('steer_session_prompt', { sessionId, prompt });
}

/** Cancel only the run accepted by a particular send_prompt invocation. */
export function cancelReceivedTurn(sessionId: string, expectedTurn: string): Promise<boolean> {
  return invoke<boolean>('cancel_turn', { sessionId, expectedTurn });
}

/**
 * Cancel the displayed turn. Resolves to false when no displayed turn was
 * running. T78: an optional `sessionId` targets that session's running turn
 * instead (same optional-argument behavior as `cancel_turn`).
 */
export function cancelTurn(sessionId?: string): Promise<boolean> {
  return sessionId === undefined
    ? invoke<boolean>('cancel_turn')
    : invoke<boolean>('cancel_turn', { sessionId });
}

/**
 * T78: cancel the running turn of `sessionId` (background or displayed)
 * without switching the display; used by the session row/tab/Inbox "Stop
 * turn" controls. Resolves true when the turn was signalled; idle/unknown
 * targets reject with `No turn is running in this session.` (the UI treats
 * that as a Stop racing a finish) and other sessions' turns are never touched.
 */
export function stopSessionTurn(sessionId: string): Promise<boolean> {
  return invoke<boolean>('stop_session_turn', { sessionId });
}

/** Only the shell processes already running when the user requested the transfer. */
export function backgroundSessionShells(
  sessionId: string, workspace: string, messageId: string, callIds: readonly string[],
): Promise<number> {
  return invoke<number>('background_session_shells', { sessionId, workspace, messageId, callIds });
}

export interface AsideTarget {
  chat: EffortTarget & { session_id: string };
  created_at: number;
  base_model: string;
  provider: string;
  mode: AgentMode;
}

export interface GoalDraftTarget extends Omit<AsideTarget, 'chat' | 'created_at'> {
  chat: EffortTarget & { session_id: null };
  effort: ReasoningVariantId;
}

export type GoalTarget = AsideTarget | GoalDraftTarget;

export interface GoalStatus {
  revision: string;
  objective: string;
  rounds: number;
  stalls: number;
  complete: boolean;
  reason: string;
}

export interface GoalView {
  session_id: string;
  workspace: string;
  created_at: number;
  active_turn: string | null;
  goal: GoalStatus | null;
}

export type GoalAction =
  | { kind: 'set'; objective: string }
  | { kind: 'resume' }
  | { kind: 'clear' };

export interface GoalPreview {
  session_id: string;
  /** Present only when this review reserved the first turn of a draft. */
  created_at?: number;
  review_id: string;
  action: 'start' | 'replace' | 'resume' | 'clear';
  objective: string;
  provider: string;
  model: string;
  max_checks: number;
  pricing_unknown?: boolean;
  input_cost_per_mtok: number;
  output_cost_per_mtok: number;
}

export interface GoalContext {
  access: 'ask';
  fast: false;
  attachment_count: 0;
}

interface GoalRequest<T extends GoalTarget> {
  request_id: string;
  target: T;
  context: GoalContext;
}

export function readGoal(target: AsideTarget) {
  return invoke<GoalView>('read_goal', { target });
}

export function prepareGoal(request: GoalRequest<GoalTarget> & { expected_revision: string | null; action: GoalAction }) {
  return invoke<GoalPreview>('prepare_goal', { request });
}

export type GoalApproval = GoalRequest<AsideTarget> & { review_id: string };

export function approveGoal(approval: GoalApproval) {
  return invoke<SendPromptResult & { cleared: boolean }>('approve_goal', { approval });
}

export function cancelGoalReview(requestId: string) {
  return invoke<boolean>('cancel_goal_review', { requestId });
}

export function pauseGoal(target: AsideTarget, turn: string) {
  return invoke<boolean>('pause_goal', { target, turn });
}

export type AsideThread =
  | { kind: 'new' }
  | { kind: 'follow'; request_id: string; review_id: string };

export interface AsideKey {
  id: string;
  revision: string;
}

export interface AsideSummary {
  key: AsideKey;
  updated_at: number;
  count: number;
  first_question: string | null;
}

export interface SavedAside {
  session_id: string;
  review_id: string;
  key: AsideKey;
  exchanges: { question: string; answer: string }[];
}

export function listAsideThreads(target: AsideTarget): Promise<AsideSummary[]> {
  return invoke<AsideSummary[]>('list_aside_threads', { target });
}

export function openAsideThread(requestId: string, target: AsideTarget, key: AsideKey): Promise<SavedAside> {
  return invoke<SavedAside>('open_aside_thread', { requestId, target, key });
}

export function deleteAsideThread(target: AsideTarget, key: AsideKey): Promise<void> {
  return invoke<void>('delete_aside_thread', { target, key });
}

// Text never comes from the WebView. Only the receipt for the latest
// completed answer can identify the local copy to save or hand over.
export function saveAsideThread(
  target: AsideTarget, source: Extract<AsideThread, { kind: 'follow' }>, previous: AsideKey | null,
): Promise<AsideKey> {
  return invoke<AsideKey>('save_aside_thread', { target, source, previous });
}

export function asideHandoff(
  target: AsideTarget, source: Extract<AsideThread, { kind: 'follow' }>,
): Promise<string> {
  return invoke<string>('aside_handoff', { target, source });
}

export interface AsidePreview {
  review_id: string;
  lookups?: { choices: string[]; sources: string[] };
  session_id: string;
  provider: string;
  model: string;
  body: string;
  excerpts: number;
  exchanges?: number;
  output_limit: number;
  pricing_unknown?: boolean;
  input_cost_per_mtok: number;
  output_cost_per_mtok: number;
}

export function prepareAside(
  requestId: string, target: AsideTarget, question: string, includeContext: boolean, thread?: AsideThread,
): Promise<AsidePreview> {
  return invoke<AsidePreview>('prepare_aside', { requestId, target, question, includeContext, thread });
}

export type AsideSelection = { message_id: string; role: 'user' | 'assistant'; text: string };

export function prepareAsideSelection(
  requestId: string, target: AsideTarget, question: string, selection: AsideSelection,
): Promise<AsidePreview> {
  return invoke<AsidePreview>('prepare_aside_selection', { requestId, target, question, selection });
}

export function askAside(requestId: string, reviewId: string): Promise<string> {
  return invoke<string>('ask_aside', { requestId, reviewId });
}

/** Read-only lookups are opt-in for one question. Each charge and each
 * local read uses a different native, single-use decision. */
export type AsideLookupReply =
  | { kind: 'answer'; answer: string }
  | { kind: 'lookup'; approval_id: string; description: string };

export function prepareAsideLookup(
  requestId: string, target: AsideTarget, question: string, includeContext: boolean, thread: AsideThread,
): Promise<AsidePreview> {
  return invoke<AsidePreview>('prepare_aside_lookup', { requestId, target, question, includeContext, thread });
}

export function askAsideLookup(requestId: string, reviewId: string): Promise<AsideLookupReply> {
  return invoke<AsideLookupReply>('ask_aside_lookup', { requestId, reviewId });
}

export function approveAsideLookup(requestId: string, approvalId: string): Promise<AsidePreview> {
  return invoke<AsidePreview>('approve_aside_lookup', { requestId, approvalId });
}

export function cancelAside(requestId: string): Promise<boolean> {
  return invoke<boolean>('cancel_aside', { requestId });
}

/** Only a displayed primary chat or a fresh draft can open this report. */
export interface WorkspaceStatsTarget {
  chat: EffortTarget;
  mode: AgentMode;
  created_at: number | null;
}

export type WorkspacePeriod = 'today' | 'seven_days' | 'thirty_days' | 'ninety_days' | 'year' | 'all';

export interface RecordedUsage extends TokenUsage {
  steps: number;
  titles?: number;
  compactions?: number;
  asides?: number;
  goal_checks?: number;
  cost_usd: number;
}

export interface WorkspaceToolOutcomes {
  succeeded: number;
  failed: number;
  /** Only present for an explicit cancellation. Legacy records lack this field. */
  cancelled?: number;
  unfinished: number;
}

/** The number of replies with no usable step and the number of measured
 * requests with missing fields. A request can lack both price and tokens. */
export interface WorkspaceUsageCoverage {
  missing_steps: number;
  unconfirmed_costs: number;
  missing_tokens: number;
}

export interface WorkspaceStats {
  id: string;
  revision: number;
  period: WorkspacePeriod;
  first_day: number;
  last_day: number;
  history_limited: boolean;
  activity: [number, number][];
  active_days: number;
  longest_streak: number;
  sessions: number;
  subagents: number;
  user_messages: number;
  assistant_messages: number;
  tool_calls: number;
  usage: RecordedUsage;
  /** Absent on older hosts. */
  coverage?: WorkspaceUsageCoverage;
  tokens: number;
  unknown_cache: boolean;
  models: { name: string; tokens: number; usage: RecordedUsage }[];
  /** Older hosts only report calls. New hosts include both totals and all row outcomes. */
  tool_outcomes?: WorkspaceToolOutcomes;
  tools: { name: string; calls: number; outcomes?: WorkspaceToolOutcomes }[];
}

export function openWorkspaceStats(target: WorkspaceStatsTarget): Promise<string> {
  return invoke<string>('open_workspace_stats', { target });
}

export function readWorkspaceStats(id: string, revision: number, period: WorkspacePeriod): Promise<WorkspaceStats> {
  return invoke<WorkspaceStats>('read_workspace_stats', { id, revision, period });
}

export function closeWorkspaceStats(id: string): Promise<void> {
  return invoke<void>('close_workspace_stats', { id });
}

/** Worker controls bind both the stored model and the effective primary model. */
export interface WorkerActivityTarget {
  chat: EffortTarget & { session_id: string };
  created_at: number;
  model_id: string;
  mode: AgentMode;
}

export interface ActiveWorker {
  id: string;
  mode: AgentMode;
  /** For a running Explore helper, the active worker that requested it. */
  parent_id?: string;
  /** Single-use native request for one live background launch. */
  ticket: string | null;
}

export interface WorkerActivity {
  review_id: string;
  rows: ActiveWorker[];
  truncated: boolean;
}

/** Parent launch identities only. This does not create a worker review. */
export interface WorkerLaunch {
  message_id: string;
  call_id: string;
}

export function sessionWorkerLaunches(target: WorkerActivityTarget, turnId: string): Promise<WorkerLaunch[]> {
  return invoke<WorkerLaunch[]>('session_worker_launches', { target, turnId });
}

export function listSessionWorkers(target: WorkerActivityTarget): Promise<WorkerActivity> {
  return invoke<WorkerActivity>('list_session_workers', { target });
}

export function stopSessionWorker(
  target: WorkerActivityTarget, reviewId: string, id: string, ticket: string,
): Promise<boolean> {
  return invoke<boolean>('stop_session_worker', { target, reviewId, id, ticket });
}

export function dismissSessionWorkers(reviewId: string): Promise<void> {
  return invoke<void>('dismiss_session_workers', { reviewId });
}

/** Desktop job snapshots contain neither the command nor a path to its logs. */
export interface SessionJobRow {
  id: string;
  notification_id: string;
  status: 'running' | 'exited' | 'killed' | 'timed_out';
  stopping: boolean;
  elapsed_ms: number;
}

export interface SessionJobOutput {
  job: SessionJobRow;
  lines: string[];
  clipped: boolean;
}

export function listSessionJobs(sessionId: string, workspace: string): Promise<SessionJobRow[]> {
  return invoke<SessionJobRow[]>('list_session_jobs', { sessionId, workspace });
}

export function readSessionJob(
  sessionId: string, workspace: string, id: string, notificationId: string,
): Promise<SessionJobOutput> {
  return invoke<SessionJobOutput>('read_session_job', { sessionId, workspace, id, notificationId });
}

export function stopSessionJob(
  sessionId: string, workspace: string, id: string, notificationId: string,
): Promise<SessionJobRow> {
  return invoke<SessionJobRow>('stop_session_job', { sessionId, workspace, id, notificationId });
}

/** Read the status of one permission already shown in the main window. */
export function checkPermissionPending(requestId: string): Promise<boolean> {
  return invoke<boolean>('check_permission_pending', { requestId });
}

/** The main window can inspect the quoted project pattern for the displayed
 * request. Only the permission engine knows how to construct that pattern. */
export function previewPermissionRule(request: PermissionRequest): Promise<string | null> {
  const { id: requestId, session_id: sessionId, action, target } = request;
  return invoke<string | null>('preview_permission_rule', { requestId, sessionId, action, target });
}

/** Probe one active tool call without submitting a decision or its preview. */
export function canDenyPermissionWithFeedback(requestId: string, sessionId: string, reviewedBatch = false): Promise<boolean> {
  return invoke<boolean>('can_deny_permission_with_feedback', {
    requestId, sessionId, ...(reviewedBatch ? { reviewedBatch } : {}),
  });
}

export function denyPermissionWithFeedback(requestId: string, sessionId: string, feedback: string): Promise<boolean> {
  return invoke<boolean>('deny_permission_with_feedback', { requestId, sessionId, feedback });
}

/** A false delivery result can also mean a one-time prompt rejected Always. */
export function replyPermission(
  requestId: string,
  decision: PermissionDecision,
  automatic = false,
): Promise<boolean> {
  return invoke<boolean>('reply_permission', { requestId, decision, ...(automatic ? { automatic } : {}) });
}

/** The visible main-window Deny action for a reviewed read batch only. */
export function declineReviewedPermission(
  requestId: string, reviewedSessionId: string, scope: 'identical' | 'step',
): Promise<boolean> {
  return invoke<boolean>('reply_permission', {
    requestId, decision: 'deny', reviewedSessionId, ...(scope === 'step' ? { denyStepReads: true } : {}),
  });
}

/**
 * T43: pending questions, oldest first. Called on mount/reload because a
 * `question-asked` event may have been missed while the webview was loading;
 * the turn is still blocked in the tool until answered/skipped/cancelled.
 */
export function pendingQuestions(): Promise<PendingQuestion[]> {
  return invoke<PendingQuestion[]>('pending_questions');
}

/**
 * T43: submit answers for one pending question. `answers` has exactly one entry
 * per question (in order): 0-based option indices + optional custom text. The
 * host validates the whole set against the pending question and returns the
 * resolved event payload (`answered`); invalid/stale ids reject cleanly.
 */
export function answerQuestion(
  questionId: string,
  answers: readonly QuestionAnswerInput[],
): Promise<QuestionResolvedEvent> {
  return invoke<QuestionResolvedEvent>('answer_question', { questionId, answers });
}

/**
 * T43: skip a pending question. The waiting tool resumes with a clear
 * "user declined" result and the turn continues (it is not an error).
 */
export function skipQuestion(questionId: string): Promise<QuestionResolvedEvent> {
  return invoke<QuestionResolvedEvent>('skip_question', { questionId });
}

/**
 * T111: pending secret requests, oldest first. Called on mount/reload because
 * a `secret-requested` event may have been missed while the webview was
 * loading; the turn is still blocked in the tool until saved/skipped/cancelled.
 */
export function pendingSecretRequests(): Promise<PendingSecretRequest[]> {
  return invoke<PendingSecretRequest[]>('pending_secret_requests');
}

/**
 * T111: save the value the user typed in the masked secret modal. `value` is
 * write-only: it goes only to `answer_secret_request`, is written by the host
 * straight into the T107 `0600` store for the requesting turn's workspace, and
 * is never returned or logged. `scope` is the user's choice in the modal.
 * Rejects cleanly on an invalid value (request stays pending for an inline
 * retry) or a stale id.
 */
export function answerSecretRequest(
  secretRequestId: string,
  value: string,
  scope: EnvSecretScope,
): Promise<SecretRequestResolvedEvent> {
  return invoke<SecretRequestResolvedEvent>('answer_secret_request', {
    secretRequestId,
    value,
    scope,
  });
}

/**
 * T111: skip a pending secret request (Esc / Skip). The waiting tool resumes
 * with a normal "User declined to provide the secret." result; the turn
 * continues (it is not an error).
 */
export function skipSecretRequest(secretRequestId: string): Promise<SecretRequestResolvedEvent> {
  return invoke<SecretRequestResolvedEvent>('skip_secret_request', { secretRequestId });
}

/** Bind the action to a specific saved chat or to the workspace's unpersisted draft. */
export function enableEditing(sessionId: string | null, workspacePath: string): Promise<AgentMode> {
  const target = sessionId === null
    ? { expectedDraftWorkspace: workspacePath }
    : { expectedSessionId: sessionId };
  return invoke<AgentMode>('switch_mode', { mode: 'build', ...target });
}

/** Explicit archive overrides for local chats. Missing IDs use the desktop preference. */
export function getSessionArchives(): Promise<Record<string, boolean>> {
  return invoke<Record<string, boolean>>('get_session_archives');
}

export function setSessionArchived(sessionId: string, archived: boolean): Promise<void> {
  return invoke<void>('set_session_archived', { sessionId, archived });
}

/** Replay one group only if every stored owner and previous choice still match. */
export function replaySessionArchives(
  expectedWorkspace: string,
  owners: ClosedChatOwner[],
  archived: boolean,
  expectedArchived?: 'legacy',
): Promise<boolean> {
  return invoke<boolean>('replay_session_archives', {
    expectedWorkspace,
    owners: owners.map((owner) => [owner.id, owner.workspace_path, owner.created_at]),
    archived,
    ...(expectedArchived !== undefined ? { expectedArchived } : {}),
  });
}

export function listSessions(): Promise<SessionDto[]> {
  return invoke<SessionDto[]>('list_sessions');
}

/**
 * Recent projects for the project switcher: workspaces discovered from session
 * history (existing directories only), with the active workspace included even
 * with zero sessions and pinned first.
 */
export function listProjects(): Promise<ProjectDto[]> {
  return invoke<ProjectDto[]>('list_projects');
}

/**
 * List recent primary sessions across all available projects or in one
 * exact project, newest first (host-capped at 200).
 */
export function getHomeOverview(workspace?: string, anchor?: HomePageAnchor): Promise<HomeOverview> {
  // A project filter applies before the host's cap. The active workspace
  // path in the reply still identifies the display that requested it.
  if (anchor) return invoke<HomeOverview>('get_home_overview', {
    ...(workspace === undefined ? {} : { workspace }), anchor,
  });
  return workspace === undefined
    ? invoke<HomeOverview>('get_home_overview')
    : invoke<HomeOverview>('get_home_overview', { workspace });
}

/**
 * T24 full-text search across session titles and stored transcripts in every
 * visible project. Literal case-insensitive substring matching; queries shorter
 * than 2 characters resolve to `[]`; `limit` defaults to 50 (clamped to 1..100).
 * Hits carry match counts and up to two sanitized plain-text snippets with
 * UTF-16 highlight offsets; archived sessions are included and filtered by the
 * Search view's own overlay.
 */
export function searchSessionTranscripts(
  query: string,
  limit = 50,
  workspace?: string,
  request?: SessionSearchRequest,
): Promise<SessionSearchHit[]> {
  // The host accepts exact Home project keys and scopes before ranking.
  return invoke<SessionSearchHit[]>('search_sessions', {
    query, limit, ...(workspace === undefined ? {} : { workspace }), ...(request ? { request } : {}),
  });
}

/** Inclusive UTC days for title creation or the individual matching message.
 * Ordering applies within each pinned and unpinned group. */
export interface SessionSearchCriteria {
  since: string | null;
  until: string | null;
  sort: 'relevance' | 'updated';
}

/** Overlay for a single view. All ID lists are unique and bounded. */
export interface SessionSearchVisibility {
  hidden: string[];
  archived: string[];
  pinned: string[];
  omitted: string[];
  showArchived: boolean;
  showHidden: boolean;
  criteria?: SessionSearchCriteria;
  /** Only a continuation returned by a filtered search in this view. */
  cursor?: string;
}

export interface SessionSearchNext {
  kind: 'matches' | 'older';
  cursor: string;
}

export interface VisibleSessionSearch {
  hits: (SessionSearchHit & { archived: boolean })[];
  next?: SessionSearchNext;
  partial?: true;
  archived_count: number;
  hidden_count: number;
}

/** Older hosts return the unfiltered array. Never retry a rejected search without its filters. */
export function searchVisibleSessions(
  query: string,
  limit: number,
  workspace: string | undefined,
  request: SessionSearchRequest,
  visibility: SessionSearchVisibility,
): Promise<VisibleSessionSearch | SessionSearchHit[]> {
  return invoke('search_sessions', {
    query, limit, ...(workspace === undefined ? {} : { workspace }), request, visibility,
  });
}

/** A generation belongs to exactly one mounted search view. */
export interface SessionSearchRequest {
  consumer: string;
  sequence: number;
}

export function cancelSessionSearch(request: SessionSearchRequest): Promise<void> {
  return invoke<void>('cancel_session_search', { request });
}

/**
 * Rename the active session (T5.2). The title is trimmed by the host and must
 * be non-empty and at most 120 characters. Resolves with the refreshed ready
 * `WorkspaceSnapshot`, so sidebar, breadcrumb and Home can update from one
 * payload; model, mode and messages are preserved.
 */
export function renameSession(title: string, expected?: TitleTarget): Promise<WorkspaceSnapshot> {
  return invoke<WorkspaceSnapshot>('rename_session', expected ? { title, expected } : { title });
}

export interface TitleTarget {
  session_id: string;
  created_at?: number;
  workspace: string;
  title: string;
}

export function generateTitle(target: TitleTarget): Promise<string> {
  return invoke<string>('generate_title', { target });
}

export function changeSessionDirectory(sessionId: string, workspace: string, path: string | null) {
  return invoke<string>('change_session_directory', { sessionId, workspace, path });
}

/** Interactive shell commands are scoped to this Build chat and never sent as prompts. */
export function runSessionShell(sessionId: string, workspace: string, command: string, requestId: string) {
  return invoke<{ success: boolean; output: string }>('run_session_shell', { sessionId, workspace, command, requestId });
}

export function cancelSessionShell(requestId: string) {
  return invoke<boolean>('cancel_session_shell', { requestId });
}

/** Permission effects editable in Settings → Permissions (T6.3). */
export type PermissionEffect = 'allow' | 'ask' | 'deny';

/** One explicit global pattern rule, in permission-engine evaluation order (T19). */
export interface PermissionPatternRule {
  /** Canonical action key this rule belongs to. */
  action: string;
  /** Glob pattern as written in `[permissions.<action>]` (for example `git *`). */
  pattern: string;
  /** Effect for this pattern: allow, ask or deny. */
  effect: PermissionEffect;
}

/** One global permission setting in the Settings overview. */
export interface PermissionSetting {
  /** Canonical action key: read, edit, glob, grep, shell, webfetch, subagent, mcp. */
  action: string;
  /** Effective global effect (`ask` when no rule exists — engine fallback). */
  effect: PermissionEffect;
  /** True when a pattern table exists for this action in the global config. */
  has_pattern_rules: boolean;
  /** Number of pattern rules in that table (0 for a string/missing entry). */
  pattern_count: number;
  /**
   * Explicit global pattern rules in engine evaluation order (least specific
   * first; last matching rule wins; global Deny always wins). Empty for a
   * single string shorthand or a missing action. Project rules are never sent.
   */
  rules: PermissionPatternRule[];
}

/** Normalized MCP transport exposed by the host (`http` covers streamable HTTP). */
export type McpTransport = 'stdio' | 'http';

/** Configured negotiation policy. Absence preserves the initialize-first default. */
export type McpProtocol = 'auto' | 'legacy' | '2026-07-28';

/** Per-phase limits in milliseconds. Omitted phases inherit the global setting. */
export interface McpTimeouts {
  startup?: number;
  catalog?: number;
  execution?: number;
}

/**
 * T67: OAuth state of one MCP server. `none` = no OAuth involved (stdio,
 * `oauth = false`, or HTTP connected without a token), `needs_auth` = Sign in
 * required, `pending` = browser sign-in running, `authorized` = tokens stored,
 * `error` = last sign-in/refresh failed (see `auth_message`).
 */
export type McpAuthState = 'none' | 'needs_auth' | 'pending' | 'authorized' | 'error';

/**
 * T67: secret-free OAuth settings of one remote MCP server. The client
 * **secret** is write-only — only `has_client_secret` says whether one is
 * stored; access/refresh tokens never reach the webview.
 */
export interface McpOAuthSetting {
  /** False only when the global config sets `oauth = false`. */
  enabled: boolean;
  /** True when an `oauth` key exists in the global config. */
  configured: boolean;
  /** Pre-registered client id (not a secret), or null for dynamic registration. */
  client_id: string | null;
  /** Whether a client secret is stored — never the secret value. */
  has_client_secret: boolean;
  scope: string | null;
  redirect_uri: string | null;
  auth_server_metadata_url: string | null;
}

/**
 * One global MCP server entry (T13, OAuth in T67). `env` / `headers` **values**
 * are never sent to the webview — only the configured key names (`env_keys` /
 * `header_keys`) so the edit form can leave a secret blank to keep it.
 */
export interface McpServerSetting {
  name: string;
  protocol?: McpProtocol;
  /** Only this server's overrides. Null means the saved values are invalid. */
  timeout?: McpTimeouts | null;
  /** Normalized transport: `stdio` or `http`. */
  transport: McpTransport;
  /** `command args…` for stdio or the URL for HTTP servers. */
  summary: string;
  enabled: boolean;
  /** Metadata discovery only. Skill content always requires a separate decision. */
  skills?: boolean;
  /** Opaque review of this exact saved registration, issued only by a supporting host. */
  skills_revision?: string | null;
  /** Opaque HTTP registration and account review from this window. */
  auth_revision?: string | null;
  /** Exact stdio command (empty for HTTP servers). */
  command: string;
  /** Fixed stdio launch directory, when configured. */
  cwd?: string;
  /** Explicitly shared as the MCP root on this child connection. */
  share_cwd?: boolean;
  /** Exact stdio arguments (empty for HTTP servers). */
  args: string[];
  /** Exact HTTP URL (empty for stdio servers). */
  url: string;
  /** Names of configured environment variables — never values. */
  env_keys: string[];
  /** Names of configured request headers — never values. */
  header_keys: string[];
  /** Whether the live runtime has this server connected (T57). */
  connected: boolean;
  /** Number of tools registered from the connected server (0 when not connected). */
  tool_count: number;
  /** Number of prompts cached from the connected server's `prompts/list` (T57). */
  prompt_count: number;
  /** Number of resources cached from the connected server's `resources/list` (T57). */
  resource_count: number;
  /** Number of resource templates cached from `resources/templates/list` (T57). */
  resource_template_count: number;
  /** True when the connected server supplied non-empty `initialize` instructions (T57). */
  has_instructions: boolean;
  /** T67: OAuth auth state (`none` / `needs_auth` / `pending` / `authorized` / `error`). */
  auth: McpAuthState;
  /** T67: clean auth detail (why sign-in is needed / what failed), if any. */
  auth_message: string | null;
  /** T67: secret-free OAuth settings of this remote server. */
  oauth: McpOAuthSetting;
}

/**
 * T67: OAuth fields accepted by `upsert_mcp_server` (camelCase JS keys).
 * Omitted fields keep the stored setting; a blank `clientSecret` keeps the
 * stored secret; `clientId: ""` / `scope: ""` clear those keys; `disabled`
 * writes `oauth = false`; `auto` writes `oauth = true` when no table fields
 * remain (OAuth on with dynamic client registration).
 */
export interface McpOAuthInput {
  disabled?: boolean;
  auto?: boolean;
  clientId?: string;
  /** Write-only: blank/omitted keeps the stored client secret. */
  clientSecret?: string;
  removeClientSecret?: boolean;
  scope?: string;
  redirectUri?: string;
  authServerMetadataUrl?: string;
}

/** T67: auth state returned by `mcp_auth_status` / `start_mcp_oauth` / `retry_mcp_auth`. */
export interface McpAuthStatus {
  auth: McpAuthState;
  auth_message: string | null;
}

/** T67: payload of the `mcp-auth-changed` event (never contains tokens). */
export interface McpAuthChangedEvent extends McpAuthStatus {
  /** Configured MCP server name. */
  server: string;
}

/** T87: what changed on an MCP server's live catalog. */
export type McpCatalogChangeKind =
  | 'tools'
  | 'prompts'
  | 'resources'
  | 'resource_updated'
  | 'subscriptions';

/** T87: payload of the `mcp-catalog-changed` event (secret-free). */
export interface McpCatalogChangedEvent {
  /** Configured MCP server name. */
  server: string;
  /** What changed on that server. */
  change: McpCatalogChangeKind;
  /** Monotonic manager generation after the change was applied. */
  generation: number;
  /** Resource URI for `resource_updated` / subscription changes. */
  uri?: string;
}

/** One key/value row in the MCP add/edit form. */
export interface McpKeyValueInput {
  key: string;
  /** Blank means "keep the stored secret" when `key` is already configured. */
  value: string;
}

/**
 * Add/edit payload for `upsert_mcp_server` (camelCase JS keys; response DTOs
 * stay snake_case). `originalName` is the config key being edited; omit/null
 * to add a new server (an existing name is a collision, never an overwrite).
 * `removeEnvKeys` / `removeHeaderKeys` explicitly drop stored entries; blank
 * values for other configured keys keep their stored secret.
 */
export interface McpServerInput {
  name: string;
  /** Omitted by older clients and unversioned entries. Preserved on edit. */
  protocol?: McpProtocol;
  /** Omit to leave untouched. An empty object clears all overrides. */
  timeout?: McpTimeouts;
  originalName?: string | null;
  transport: McpTransport;
  command?: string;
  args?: string[];
  url?: string;
  env?: McpKeyValueInput[];
  headers?: McpKeyValueInput[];
  removeEnvKeys?: string[];
  removeHeaderKeys?: string[];
  enabled?: boolean;
  /** Missing preserves an existing directory. Empty clears it. */
  cwd?: string;
  shareCwd?: boolean;
  /** T67: OAuth settings for a remote server (omitted = preserve on edit). */
  oauth?: McpOAuthInput;
}

/** Global defaults use null for automatic model and legacy token behavior.
 * An explicit zero is distinct from an unset reserve or retention target. */
export interface CompactionSettings {
  native_models: string[];
  automatic: boolean;
  background: boolean;
  model: string | null;
  buffer: string | number | null;
  keep_tokens: number | null;
}

export interface CompactionOverview {
  native_routes: Array<{ model: string; provider: 'openai' | 'xai'; ready: boolean; active: boolean }>;
  native_available: string[];
  native_ready: boolean;
  native_active: boolean;
  native_hidden: boolean;
  saved: CompactionSettings;
  effective: CompactionSettings;
  window: number | null;
  trigger_tokens: number | null;
  model_available: boolean;
}

/** Configured routes only. Never receive launch commands or initialization options. */
export interface LanguageServerRoute {
  id: string;
  extensions: string[];
  disabled: boolean;
}

/** Public, selectable defaults for this workspace, reviewed by the native host. */
export interface NewChatAgentSettings {
  workspace_path: string;
  revision: string;
  /** Unavailable saved names stay private. */
  selected: string | null;
  choices: { id: string; model_id: string | null }[];
}

/** Public labels only. The host keeps the underlying account state private. */
export interface ProviderProfileGroup {
  provider_id: string;
  active: string;
  choices: string[];
  environment_override: boolean;
}

export interface ProviderProfiles {
  workspace_path: string;
  revision: string;
  providers: ProviderProfileGroup[];
}

/** Settings overview returned by `get_settings_overview` / `set_permission` / MCP mutations. */
export interface SettingsOverview {
  /** Older hosts and unavailable runtimes omit this preference. */
  new_chat_agent?: NewChatAgentSettings;
  /** Absent on older hosts and when no saved accounts can be switched. */
  provider_profiles?: ProviderProfiles;
  /** Opaque native revision of the global permissions. Absent on older hosts. */
  permission_revision?: string | null;
  /** Absent on older hosts. Never infer editable defaults from missing state. */
  compaction?: CompactionOverview;
  /** Absolute path of the global config file. */
  config_path: string;
  /** Project declarations take precedence even when they match the saved
   * global model. Older hosts and unavailable workspaces omit this review. */
  project_model_overrides?: {
    workspace: string;
    title: boolean;
    explore: boolean;
    general: boolean;
  } | null;
  /**
   * Dedicated title-generation model id (T19), or `null` for Automatic (the
   * explore model, else the chat model). The runtime falls back to Automatic
   * when the chosen model/provider is unavailable.
   */
  title_model: string | null;
  /**
   * T90: automatic background-shell resume preference, read from the global
   * `auto_resume` key (default `true`). When on, a background shell that
   * finishes while its session is idle in the active workspace starts a new
   * turn delivering the pending `<background-result …>` notice(s); when off,
   * notices stay pending for the next user turn.
   */
  auto_resume: boolean;
  /** Global formatting preference and effective rule count after project opt-outs. */
  format_on_edit?: boolean;
  /** Whether the user opted in to creating local chat artifacts. */
  local_artifacts?: boolean;
  /** User opt-in and project veto, respectively. Absent on older hosts. */
  openai_decisions?: boolean;
  /** New hosts return null without a runtime. Only older hosts omit this key. */
  openai_decisions_workspace?: string | null;
  decisions_blocked?: boolean;
  /** Independent direct Google consent. Older hosts omit this entire group. */
  google_decisions?: boolean;
  google_decisions_blocked?: boolean;
  google_decisions_workspace?: string;
  /** Global choice before a project veto or an empty server set. */
  lsp_navigation?: boolean;
  lsp_navigation_workspace?: string;
  lsp_navigation_blocked?: boolean;
  lsp_navigation_locked?: boolean;
  language_servers?: LanguageServerRoute[];
  /** Explicit global preferences and the active project's restrictions. */
  anthropic_thinking_titles?: boolean;
  thinking_titles_blocked?: boolean;
  anthropic_thinking_updates?: boolean;
  thinking_updates_blocked?: boolean;
  openai_responses_websocket?: boolean;
  openai_responses_websocket_blocked?: boolean;
  openai_concise_responses?: boolean;
  openai_concise_responses_blocked?: boolean;
  mcp_app_views?: boolean;
  mcp_app_views_blocked?: boolean;
  /** Global handoff opt-in and project veto. Both are absent on older hosts. */
  session_control?: boolean;
  session_control_blocked?: boolean;
  formatter_count?: number;
  /**
   * Subagent (Explore) model id (T41), read from the global
   * `[agents.explore] model`, or `null` for Automatic (the chat model). A
   * project `opencode.toml` explore model can still override it at runtime;
   * the runtime falls back to Automatic when the model/provider is unavailable.
   */
  subagent_model: string | null;
  /**
   * General subagent model id (T47), read from the global
   * `[agents.general] model`, or `null` for Automatic (the chat model). The
   * write-capable General child of the `subagent` tool is the only consumer; a
   * project `opencode.toml` general model can still override it at runtime and
   * the runtime falls back to the chat model when the model/provider is
   * unavailable.
   */
  general_model: string | null;
  /**
   * Loaded custom agent definitions (T52/T65: primary, subagent and all
   * modes), sorted by name, from the global `agents/` dir and the workspace
   * `.opencode/agents/` dir (project overrides global). Read-only: the prompt
   * body never leaves the backend.
   */
  custom_agents: CustomAgentSetting[];
  /**
   * Non-fatal custom-agent loader notices (skipped invalid/hidden/disabled
   * definitions and ignored OpenCode fields).
   */
  custom_agent_notices: string[];
  /**
   * T82: every valid custom agent file row for Settings → Agents (project and
   * global scopes, shadowed rows, disabled rows and legacy `agent/` alias
   * rows), read live from disk. Prompt bodies are user content shown only in
   * the user's own Settings editor; the original read-only `custom_agents`
   * list above keeps its shape and never carries prompt bodies.
   */
  custom_agent_rows: CustomAgentRow[];
  permissions: PermissionSetting[];
  /** Missing on older hosts. Empty means built-in defaults. */
  mcp_timeout_defaults?: McpTimeouts | null;
  mcp_servers: McpServerSetting[];
  /**
   * Custom slash commands (T79) read live from the project
   * `.opencode/commands/` and global `commands/` directories. For each name
   * the project row (effective) comes before a shadowed global row; both
   * scopes stay listed so either file can be edited or deleted. Templates are
   * user content shown only in the user's own Settings editor.
   */
  custom_commands: CustomCommandSetting[];
  /**
   * Non-fatal custom-command loader notices (skipped malformed/symlinked
   * files or directories); secret-free.
   */
  custom_command_notices: string[];
  /**
   * T86: every custom skill file row for Settings → Skills, read live from the
   * project `.opencode/skills/<id>/SKILL.md` and global `skills/<id>/SKILL.md`
   * locations. For each id the project row (effective) comes before a shadowed
   * global row; both scopes stay listed so either file can be edited or
   * deleted. Instructions bodies are user content shown only in the user's
   * own Settings editor.
   */
  custom_skill_rows: CustomSkillRow[];
  /** Global opt-in and the active project's effective veto. Older hosts omit these. */
  compatible_skills_workspace?: string;
  compatible_skills?: boolean;
  compatible_skills_blocked?: boolean;
  compatible_skill_rows?: CompatibleSkillRow[];
  /**
   * Non-fatal custom-skill loader notices (skipped malformed/symlinked files
   * or folders); secret-free.
   */
  custom_skill_notices: string[];
  /**
   * T116: saved default web-search provider from the global
   * `[websearch] provider` key: `auto` (Tavily first, then Exa fallback),
   * `tavily`, `exa` or `off` (disable built-in searches). Missing values read
   * as `auto`. Shared use: the `websearch` agent tool (desktop/TUI/CLI) and
   * `test_websearch` read the global config live; an explicit tool `provider`
   * argument cannot override Off.
   */
  websearch_provider: WebsearchProviderId;
  /**
   * T116: whether `TAVILY_API_KEY` is configured for the active workspace
   * (T107 env-secret store project→global, then process env). Presence only —
   * the value, length and source are never exposed. Keyless search works when
   * false.
   */
  tavily_key_set: boolean;
  /**
   * T116: whether `EXA_API_KEY` is configured for the active workspace
   * (T107 env-secret store project→global, then process env). Presence only —
   * the value, length and source are never exposed. Keyless search works when
   * false.
   */
  exa_key_set: boolean;
}

/**
 * T116: saved default web-search provider preference (`auto` = Tavily first,
 * then Exa fallback, `tavily`/`exa` = that provider only, `off` = disabled).
 */
export type WebsearchProviderId = 'auto' | 'tavily' | 'exa' | 'off';

/** T116: one top result from the Settings "Test search" check (title + URL only). */
export interface WebsearchTestHit {
  title: string;
  url: string;
}

/**
 * T116: result of `test_websearch`. No secrets, snippets or raw provider
 * bodies: winning provider, fallback flag + body-free note, result count, the
 * top 3 title/URL pairs and the measured latency.
 */
export interface WebsearchTestResult {
  /** Winning provider id (`tavily` or `exa`). */
  provider: Exclude<WebsearchProviderId, 'auto' | 'off'>;
  /** True when the preferred provider failed/returned nothing and another answered. */
  fallback: boolean;
  /** Body-free fallback reason, e.g. `Tavily: rate limited (HTTP 429)`. */
  fallback_note: string | null;
  /** Total usable results returned by the provider (before the top-3 slice). */
  results_count: number;
  /** At most 3 results: title + URL only. */
  top: WebsearchTestHit[];
  /** Measured provider latency in milliseconds. */
  latency_ms: number;
}

/** T79: layer a custom command file lives in (`project` overrides `global`). */
export type CustomCommandScope = 'project' | 'global';

/**
 * One custom command file row for Settings → Commands (T79). Unlike the
 * composer's effective slash menu, both scopes stay visible: a global command
 * hidden by a same-named project command is still listed with
 * `shadowed: true`, and the project row carries `overrides_global: true`.
 */
export interface CustomCommandSetting {
  /** Command name without the leading slash (filename stem). */
  name: string;
  /** One-line `description` frontmatter value, or `null` when absent. */
  description: string | null;
  /** Optional `argument-hint` frontmatter value. */
  argument_hint: string | null;
  /** T91: optional `agent` frontmatter value (null/absent = session agent). */
  agent?: string | null;
  /** T91: optional catalog `model` frontmatter value (null/absent = session model). */
  model?: string | null;
  /** T91: `subtask` frontmatter boolean (run as a child task). */
  subtask?: boolean;
  /** Prompt template body (Markdown; may contain `$ARGUMENTS` / `$1..$N`). */
  template: string;
  /** `project` (`.opencode/commands`) or `global` (`commands`) layer. */
  scope: CustomCommandScope;
  /** Source Markdown file path, normalized to `/` separators (display only). */
  path: string;
  /** True for a project command that overrides a same-named global command. */
  overrides_global: boolean;
  /** True for a global command hidden by a same-named project command. */
  shadowed: boolean;
  /**
   * Names of unknown frontmatter keys preserved verbatim when editing.
   * `agent`, `model` and `subtask` are managed execution fields (T91) and
   * never appear here.
   */
  extra_fields: string[];
}

/**
 * T91: per-invocation overrides expanded from a typed custom command's
 * frontmatter. Sent with `send_prompt` / `send_prompt_to_session` and stored on
 * queued follow-ups, so they apply to that invocation only — the session's
 * saved agent, model and mode stay untouched.
 */
export interface CommandOverrides {
  /** `build`, `plan`, `explore`, `general` or a loaded custom agent name. */
  agent: string | null;
  /** Catalog model id for this turn / child task. */
  model: string | null;
  /** Run the expanded template as a real child task instead of a main turn. */
  subtask: boolean;
  /** Optional child-session title (the command description) for subtasks. */
  title?: string | null;
}

/** T79: editor input for `save_custom_command`. */
export interface CustomCommandInput {
  /** Command name without the leading slash (`[a-z0-9][a-z0-9_-]{0,31}`). */
  name: string;
  /** Required one-line description (≤200 characters). */
  description: string;
  /** Optional one-line argument hint (≤120 characters); blank/omitted = none. */
  argument_hint?: string | null;
  /** T91: optional `agent`; blank/null = the session's current agent. */
  agent?: string | null;
  /** T91: optional catalog `model`; blank/null = the session's current model. */
  model?: string | null;
  /** T91: run the expanded template as a child task (`subtask: true`). */
  subtask?: boolean;
  /** Required prompt template body (≤16 KiB). */
  body: string;
  /** `project` or `global`. */
  scope: CustomCommandScope;
}

/**
 * One loaded custom agent definition (T52/T65) for the read-only Custom agents
 * list under Settings → Models and for the composer's custom-primary picker
 * (`WorkspaceSnapshot.agents`). `model` is the configured override (`null` =
 * Automatic, the chat model); `tools` is a compact policy summary.
 */
export interface CustomAgentSetting {
  /** Agent name (filename stem); a primary is addressed as `set_agent { agentId }`. */
  name: string;
  /** One-line description (frontmatter `description` or first prompt line). */
  description: string;
  /** Which layer the effective definition came from: `global` or `project`. */
  scope: string;
  /** OpenCode mode: `primary` (main chat only), `subagent` (`subagent` tool only) or `all` (both). */
  mode: string;
  /** Configured model override, or `null` for Automatic. */
  model: string | null;
  /** Compact tool policy summary, e.g. `Only: read, glob, grep`. */
  tools: string;
}

/** T65: a selectable custom primary agent (same shape as the Settings row). */
export type AgentOption = CustomAgentSetting;

/** T82: layer a custom agent file lives in (`project` overrides `global`). */
export type CustomAgentScope = 'project' | 'global';

/** T82: managed `tools` policy kind (`inherit` = full toolset except subagent). */
export type CustomAgentToolsMode = 'inherit' | 'allow' | 'except';

/** T85: one parsed per-agent permission rule (the `permission` frontmatter map). */
export interface AgentPermissionRule {
  /** Canonical action key: read, edit, glob, grep, shell, webfetch, subagent, mcp, browser. */
  action: PermissionAction;
  /** `*` for an action-level policy, otherwise a glob pattern (`git *`). */
  pattern: string;
  /** Effect for matching targets: allow, ask or deny. */
  effect: PermissionEffect;
}

/**
 * T82: one custom agent file row for Settings → Agents. Unlike the effective
 * `custom_agents` list, both scopes stay visible (a global definition shadowed
 * by a project one is still listed), disabled rows (`hidden: true`/`disable:
 * true`) stay editable, and legacy `agent/` alias rows are read-only.
 */
export interface CustomAgentRow {
  /** Agent name (filename stem): `[a-z0-9][a-z0-9_-]{0,31}`. */
  name: string;
  /** One-line description (frontmatter `description` or first prompt line). */
  description: string;
  /** `project` (`.opencode/agents`) or `global` (`agents`) layer. */
  scope: CustomAgentScope;
  /** OpenCode mode: `primary`, `subagent` or `all`. */
  mode: string;
  /** Configured model override, or `null` for Automatic. */
  model: string | null;
  /** Compact tool policy summary, e.g. `Only: read, glob, grep`. */
  tools: string;
  /** Tool policy kind: `inherit`, `allow` or `except`. */
  tools_mode: CustomAgentToolsMode;
  /** Explicit tool names for `allow`/`except`; empty for `inherit`. */
  tools_list: string[];
  /** Optional sampling temperature (`0..=2`). */
  temperature: number | null;
  /** Optional step budget (`1..=100`). */
  steps: number | null;
  /** System prompt body (Markdown) shown in the editor. */
  prompt: string;
  /** Source Markdown file path, normalized to `/` separators (display only). */
  path: string;
  /** True for a project row that overrides a same-named global definition. */
  overrides_global: boolean;
  /** True for a row hidden from the effective set (shadowed/capped). */
  shadowed: boolean;
  /** True for a legacy `agent/` alias-folder row (read-only here). */
  alias: boolean;
  /** True when the file has `hidden: true` / `disable: true` (not loaded). */
  hidden: boolean;
  /** Names of other frontmatter keys preserved verbatim on edit. */
  extra_fields: string[];
  /**
   * T85: parsed per-agent permission rules in evaluation order (canonical
   * action order, then ascending pattern specificity). `pattern: "*"` is the
   * action-level policy; other patterns are pattern-map entries. Project rows
   * never contain `allow` entries: project agents can only narrow.
   */
  permissions: AgentPermissionRule[];
}

/** T82: editor input for `save_custom_agent`. */
export interface CustomAgentInput {
  /** Agent name (`[a-z0-9][a-z0-9_-]{0,31}`); locked on edit. */
  name: string;
  /** Required one-line description (≤240 characters). */
  description: string;
  /** `primary`, `subagent` or `all`. */
  mode: string;
  /** Optional catalog model id; blank/`null` = Automatic. */
  model?: string | null;
  /** `inherit`, `allow` or `except`. */
  tools_mode: CustomAgentToolsMode;
  /** Tool names for `allow`/`except`; empty for `inherit`. */
  tools: string[];
  /** Optional sampling temperature (`0..=2`). */
  temperature?: number | null;
  /** Optional step budget (`1..=100`). */
  steps?: number | null;
  /** Required system prompt body (≤32 KiB including frontmatter). */
  prompt: string;
  /** True writes `hidden: true` so the runtime skips the agent. */
  hidden?: boolean;
  /**
   * T85: per-agent permission rules from the editor. `pattern: "*"` is the
   * action-level policy; other patterns are pattern-map entries. Rule scopes
   * are assigned from `scope`; project rows can only narrow (the host drops
   * any `allow` entry). Omitted = no rules.
   */
  permissions?: AgentPermissionRule[];
  /** `project` or `global`. */
  scope: CustomAgentScope;
}

/**
 * Settings overview (T6.3): global config path, the eight permission actions'
 * effective global settings, and the global MCP server list. Project
 * `opencode.toml` MCP entries are ignored; MCP env/header values are never sent.
 */
export function getSettingsOverview(): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('get_settings_overview');
}

/**
 * T79: create or edit one custom command Markdown file in the project
 * `.opencode/commands/` or global `commands/` directory. Saving an existing
 * name in the same scope edits that file (unknown frontmatter preserved); the
 * same name may exist in both scopes (project overrides global). Resolves with
 * the refreshed overview; the composer slash menu is read live so the command
 * is usable immediately without a restart. Rejects with a clean string for
 * validation, reserved built-in names, symlinked paths and malformed files.
 */
export function saveCustomCommand(input: CustomCommandInput): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('save_custom_command', { input });
}

/**
 * T79: delete one custom command file from the project or global scope and
 * resolve with the refreshed overview. A missing command is a clean error.
 */
export function deleteCustomCommand(
  name: string,
  scope: CustomCommandScope,
): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('delete_custom_command', { name, scope });
}

/**
 * T82: create or edit one custom agent Markdown file in the project
 * `.opencode/agents/` or global `agents/` directory. Saving an existing name in
 * the same scope edits that file (unknown frontmatter preserved); the same
 * name may exist in both scopes (project overrides global). Resolves with the
 * refreshed overview; the composer picker/subagent tool schema refresh when
 * idle (deferred to the next idle snapshot while a displayed turn runs) and the
 * next turn always uses the saved definition. Rejects with a clean string for
 * validation, reserved built-in names, symlinked paths and malformed files.
 */
export function saveCustomAgent(input: CustomAgentInput): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('save_custom_agent', { input });
}

export function setDefaultAgent(review: NewChatAgentSettings, agent: string): Promise<SettingsOverview> {
  const { workspace_path, revision } = review;
  return invoke<SettingsOverview>('set_default_agent', { request: { workspace_path, revision, agent } });
}

export function switchProviderProfile(
  review: ProviderProfiles, provider_id: string, profile: string,
): Promise<SettingsOverview> {
  const { workspace_path, revision } = review;
  return invoke<SettingsOverview>('switch_provider_profile', {
    request: { workspace_path, revision, provider_id, profile },
  });
}

/**
 * T82: delete one custom agent file from the project or global scope and
 * resolve with the refreshed overview. A missing agent is a clean error.
 */
export function deleteCustomAgent(
  name: string,
  scope: CustomAgentScope,
): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('delete_custom_agent', { name, scope });
}

/** Read-only discovery metadata. No instruction text or editor paths. */
export interface CompatibleSkillRow {
  id: string;
  name: string;
  path: string;
  autoinvoke: boolean;
}

/** T86: layer a custom skill lives in (`project` overrides `global`). */
export type CustomSkillScope = 'project' | 'global';

/**
 * T86: one custom skill file row for Settings → Skills. Unlike the composer's
 * effective `@Skills` list, both scopes stay visible: a global skill shadowed
 * by a same-id project skill is still listed with `shadowed: true`, and the
 * project row carries `overrides_global: true`.
 */
export interface CustomSkillRow {
  /** Skill id: the folder name under `skills/` (e.g. `release-notes`). */
  id: string;
  /** Display name (`name` frontmatter, or the id when absent). */
  name: string;
  /** One-line `description` frontmatter, or `null` when absent. */
  description: string | null;
  /** Instructions body (Markdown after the frontmatter) for the editor. */
  body: string;
  /** `project` (`.opencode/skills`) or `global` (`skills`) layer. */
  scope: CustomSkillScope;
  /** Source `SKILL.md` path, normalized to `/` separators (display only). */
  path: string;
  /** True for a project skill that overrides a same-id global skill. */
  overrides_global: boolean;
  /** True for a global skill hidden by a same-id project skill. */
  shadowed: boolean;
  /** Names of unknown frontmatter keys preserved verbatim when editing. */
  extra_fields: string[];
}

/** T86: editor input for `save_custom_skill`. */
export interface CustomSkillInput {
  /** Skill id (`[a-z0-9][a-z0-9_-]{0,31}`); locked on edit. */
  id: string;
  /** Optional display `name` frontmatter; blank/`null` = default to the id. */
  name?: string | null;
  /** Required one-line description (≤240 characters). */
  description: string;
  /** Required instructions body (≤32 KiB). */
  body: string;
  /** `project` or `global`. */
  scope: CustomSkillScope;
}

/**
 * T86: create or edit one custom skill `SKILL.md` in the project
 * `.opencode/skills/<id>/` or global `skills/<id>/` directory. Saving an
 * existing id in the same scope edits that file (unknown frontmatter
 * preserved); the same id may exist in both scopes (project overrides global).
 * Resolves with the refreshed overview; `@Skills` reads the files live so the
 * skill is mentionable immediately, while the `skill` tool registry and prompt
 * listing refresh when idle (or on the next turn when a displayed turn is
 * running). Rejects with a clean string for validation, reserved ids,
 * symlinked paths and malformed files.
 */
export function saveCustomSkill(input: CustomSkillInput): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('save_custom_skill', { input });
}

/**
 * T86: delete one custom skill's `SKILL.md` from the project or global scope
 * and resolve with the refreshed overview. A missing skill is a clean error;
 * extra files in the skill folder are left untouched.
 */
export function deleteCustomSkill(
  id: string,
  scope: CustomSkillScope,
): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('delete_custom_skill', { id, scope });
}

/** Explicit project review. No allow patterns or targets cross this boundary. */
export interface ProjectApprovalPreview {
  review_id: string;
  groups: { group: string; count: number }[];
}

export function previewProjectApprovals(workspace: string): Promise<ProjectApprovalPreview> {
  return invoke('preview_project_approvals', { request: { workspace_path: workspace } });
}

export function forgetProjectApprovals(
  workspace: string, reviewId: string, group: string,
): Promise<{ removed: number }> {
  return invoke('forget_project_approvals', {
    request: { workspace_path: workspace, review_id: reviewId, group },
  });
}

interface PermissionWrite {
  workspace_path: string;
  revision: string;
  action: string;
  effect: PermissionEffect;
}

export function setPermissionHere(request: PermissionWrite & { replace_patterns: boolean }): Promise<SettingsOverview> {
  return invoke('set_permission_here', { request });
}

export function addPermissionRuleHere(request: PermissionWrite & { pattern: string }): Promise<SettingsOverview> {
  return invoke('add_permission_rule_here', { request });
}

export function removePermissionRuleHere(request: PermissionWrite & { pattern: string }): Promise<SettingsOverview> {
  return invoke('remove_permission_rule_here', { request });
}

/** Simple non-table changes on hosts predating permission revisions. */
export function setPermission(
  action: string,
  effect: PermissionEffect,
): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('set_permission', { action, effect });
}

/** Compare the last reviewed global defaults and update only this workspace's
 * live runtime. The native host checks workspace, catalog and idle state. */
export function setCompaction(
  workspacePath: string, expected: CompactionSettings, settings: CompactionSettings,
): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('set_compaction', { workspacePath, expected, settings });
}

/**
 * Set the dedicated title-generation model (T19): a catalog model id, or
 * `null` for Automatic. Unknown model ids reject cleanly; the host persists the
 * global `title_model`, rebuilds the runtime (busy turns are refused) and
 * resolves with the refreshed overview. The main chat model is untouched.
 */
export function setTitleModel(model: string | null): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('set_title_model', { model });
}

/**
 * T90: enable/disable automatic background-shell resume (`auto_resume` in the
 * global config, default on). Persists the preference and applies it
 * immediately on the running host: no runtime rebuild, no running turn is
 * cancelled, and pending debounce timers re-check the flag before starting.
 * Resolves with the refreshed overview.
 */
export function setAutoResume(enabled: boolean): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('set_auto_resume', { enabled });
}

export interface FormatterStatus {
  total: number;
  entries: Array<{
    name: string;
    found: boolean;
    extensions: string[];
    extension_count: number;
  }>;
}

export function getFormatterStatus(workspacePath: string): Promise<FormatterStatus> {
  return invoke<FormatterStatus>('get_formatter_status', { workspacePath });
}

export function setFormatOnEdit(enabled: boolean): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('set_format_on_edit', { enabled });
}

export async function previewSupportLog(capture: DiagnosticCapture): Promise<SupportLogPreview> {
  if (!isTauri()) throw new Error('Support logs require the desktop app.');
  const source = checkedCapture(capture);
  if (source.runtime !== 'desktop') throw new Error('Invalid diagnostics capture.');
  const data = await invoke<unknown>('preview_support_log', { capture: captureJson(source) });
  return checkedSupportLog(data, source);
}

// Only a short-lived receipt ever goes back to the native save dialog.
export async function saveSupportLog(ticket: string): Promise<boolean> {
  if (!isTauri()) throw new Error('Support logs require the desktop app.');
  const saved = await invoke<unknown>('save_support_log', { ticket: checkedSupportTicket(ticket) });
  if (typeof saved !== 'boolean') throw new Error('Could not save support log.');
  return saved;
}

export async function discardSupportLog(ticket: string): Promise<void> {
  if (isTauri()) await invoke('discard_support_log', { ticket: checkedSupportTicket(ticket) });
}

/** The host owns both pickers. No file path or unvalidated file content
 * crosses this boundary. The native writer decodes and re-encodes the
 * fixed schema after checking the serialized size. */
export async function saveDiagnosticsCapture(capture: DiagnosticCapture): Promise<boolean> {
  if (!isTauri()) throw new Error('Saving diagnostics requires the desktop app.');
  const saved = await invoke<unknown>('save_diagnostics_capture', { capture: captureJson(capture) });
  if (typeof saved !== 'boolean') throw new Error('Could not save diagnostics.');
  return saved;
}

export async function openDiagnosticsCapture(): Promise<DiagnosticCapture | null> {
  if (!isTauri()) throw new Error('Opening diagnostics requires the desktop app.');
  const capture = await invoke<unknown>('open_diagnostics_capture');
  return capture === null ? null : checkedCapture(capture);
}

export async function saveDiagnosticReplay(frames: readonly DiagnosticFrame[]): Promise<boolean> {
  if (!isTauri()) throw new Error('Saving a replay requires the desktop app.');
  const saved = await invoke<unknown>('save_diagnostics_replay', { replay: replayJson(frames) });
  if (typeof saved !== 'boolean') throw new Error('Could not save replay.');
  return saved;
}

export async function openDiagnosticReplay(): Promise<readonly DiagnosticFrame[] | null> {
  if (!isTauri()) throw new Error('Opening a replay requires the desktop app.');
  const replay = await invoke<unknown>('open_diagnostics_replay');
  return replay === null ? null : checkedReplay(replay);
}

export interface ArtifactInfo {
  id: string;
  title: string;
  entry: string;
  version: number;
  created_at: number;
  updated_at: number;
  file_count: number;
  bytes: number;
}

export interface ArtifactContent {
  info: ArtifactInfo;
  files: Record<string, string>;
}

export function setCloseToTray(enabled: boolean): Promise<void> {
  return invoke<void>('set_close_to_tray', { enabled });
}

/** Native hint only. Recheck the actual main window on subscription,
 * restore and focus to handle a delayed event or a page reload in the tray. */
export function listenMainVisibility(hidden: boolean, changed: () => void): Promise<UnlistenFn> {
  return listen(hidden ? 'main-window-hidden' : 'main-window-shown', changed, { target: 'main' });
}

export async function mainWindowVisible(): Promise<boolean> {
  const { getCurrentWindow } = await import('@tauri-apps/api/window');
  const current = getCurrentWindow();
  return current.label === 'main' && await current.isVisible();
}

export function setGoogleDecisions(workspacePath: string, enabled: boolean): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('set_google_decisions', { workspacePath, enabled });
}

export function setOpenaiDecisionsHere(workspacePath: string, enabled: boolean): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('set_openai_decisions_here', { workspacePath, enabled });
}

/** Compatibility for desktop hosts predating workspace-bound consent. */
export function setOpenaiDecisions(enabled: boolean): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('set_openai_decisions', { enabled });
}

export type LocalFeature = 'anthropic_thinking_titles' | 'anthropic_thinking_updates'
  | 'openai_responses_websocket' | 'openai_concise_responses' | 'mcp_app_views';

export function setLspNavigation(workspacePath: string, enabled: boolean): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('set_lsp_navigation', { workspacePath, enabled });
}

export function setCompatibleSkills(workspacePath: string, enabled: boolean): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('set_compatible_skills', { workspacePath, enabled });
}

export function setLocalFeature(
  workspacePath: string, feature: LocalFeature, enabled: boolean,
): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('set_local_feature', { workspacePath, feature, enabled });
}

export function setSessionControl(enabled: boolean): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('set_session_control', { enabled });
}

export function setLocalArtifacts(enabled: boolean): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('set_local_artifacts', { enabled });
}

export function listArtifacts(sessionId: string, workspace: string): Promise<ArtifactInfo[]> {
  return invoke<ArtifactInfo[]>('list_artifacts', { sessionId, workspace });
}

export function readArtifact(
  sessionId: string, workspace: string, id: string, version?: number,
): Promise<ArtifactContent> {
  return invoke<ArtifactContent>('read_artifact', { sessionId, workspace, id, version });
}

/** The path is an artifact member. Only the native dialog chooses the destination. */
export function saveArtifactText(
  sessionId: string, workspace: string, id: string, version: number, path: string,
): Promise<boolean> {
  return invoke<boolean>('save_artifact_text', { sessionId, workspace, id, version, path });
}

/**
 * T116: persist the default web-search provider in the global config
 * (`[websearch] provider = "auto" | "tavily" | "exa" | "off"`). The runtime
 * `websearch` tool and `test_websearch` read the global config live, so no
 * rebuild/restart is needed and running turns are undisturbed. Resolves with
 * the refreshed overview; unknown ids reject cleanly without writing.
 */
export function setWebsearchProvider(provider: WebsearchProviderId): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('set_websearch_provider', { provider });
}

/**
 * T116: run the explicit Settings **Test search** against the real fixed
 * Tavily/Exa endpoints (bounded query 1–200 characters; optional `provider`
 * overrides the preference only while search is enabled). This is a Settings check,
 * not an agent tool: no permission prompt, no session/config side effects and
 * no keys, snippets or raw bodies in the response. Clean errors surface as
 * rejected promises (rate limit, timeout, network, …).
 */
export function testWebsearch(
  query: string,
  provider?: WebsearchProviderId,
): Promise<WebsearchTestResult> {
  return invoke<WebsearchTestResult>(
    'test_websearch',
    provider === undefined ? { query } : { query, provider },
  );
}

/**
 * Set the Explore subagent model (T41): a catalog model id, or `null` for
 * Automatic (the chat model). Unknown model ids reject cleanly; the host
 * persists the global `[agents.explore] model`, rebuilds the runtime (busy
 * turns are refused) and resolves with the refreshed overview. The main chat
 * model and an explicit title-generation override are untouched.
 */
export function setSubagentModel(model: string | null): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('set_subagent_model', { model });
}

/**
 * Set the write-capable General subagent model (T47): a catalog model id, or
 * `null` for Automatic (the chat model). Unknown model ids reject cleanly; the
 * host persists the global `[agents.general] model`, rebuilds the runtime
 * (busy turns are refused) and resolves with the refreshed overview. The main
 * chat model, Explore, title generation and compaction are untouched.
 */
export function setGeneralModel(model: string | null): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('set_general_model', { model });
}

/**
 * Add (or update) one global permission pattern rule. The host validates the
 * glob, converts a single string shorthand to a pattern table keeping it as the
 * catch-all `*` rule, persists globally, applies to the live engine and
 * resolves with the refreshed overview. Busy turns are refused.
 */
export function addPermissionRule(
  action: string,
  pattern: string,
  effect: PermissionEffect,
): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('add_permission_rule', { action, pattern, effect });
}

/**
 * Remove one global permission pattern rule (matching pattern + effect). The
 * host persists globally, applies to the live engine and resolves with the
 * refreshed overview. Busy turns are refused.
 */
export function removePermissionRule(
  action: string,
  pattern: string,
  effect: PermissionEffect,
): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('remove_permission_rule', { action, pattern, effect });
}

/**
 * Add or edit one global MCP server (T13). The host validates the payload,
 * writes only `[mcp.servers.<name>]` in the global config (preserving other
 * keys and blank-value secrets), rebuilds the runtime so MCP tools reconnect
 * live (busy turns are refused), and resolves with the refreshed overview.
 */
export function upsertMcpServer(input: McpServerInput): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('upsert_mcp_server', { input });
}

/**
 * Remove one global MCP server from the global config and reconnect MCP
 * servers so its tools disappear; resolves with the refreshed overview.
 */
export function deleteMcpServer(name: string): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('delete_mcp_server', { name });
}

/**
 * Enable or disable one global MCP server (connection config preserved) and
 * reconnect live; resolves with the refreshed overview.
 */
export function setMcpServerEnabled(
  name: string,
  enabled: boolean,
): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('set_mcp_server_enabled', { name, enabled });
}

export function setMcpServerSkills(edit: {
  workspace_path: string;
  name: string;
  revision: string;
  enabled: boolean;
}): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('set_mcp_server_skills', { edit });
}

/**
 * T67: current OAuth auth state for one configured MCP server. Never returns
 * tokens or client secrets — only `{auth, auth_message}`.
 */
export function mcpAuthStatus(server: string): Promise<McpAuthStatus> {
  return invoke<McpAuthStatus>('mcp_auth_status', { server });
}

/**
 * T67: start the interactive browser OAuth sign-in for one HTTP MCP server.
 * Resolves immediately with `{auth: 'pending'}`; completion/error arrives on
 * `mcp-auth-changed` and in the settings overview (the host reconnects the
 * runtime so the server's tools appear).
 */
export function startMcpOAuth(server: string, revision: string): Promise<McpAuthStatus> {
  return invoke<McpAuthStatus>('start_mcp_oauth', { server, revision });
}

/**
 * T67: sign out of one remote MCP server — the host deletes its stored tokens
 * and client registration, reconnects the runtime and resolves with the
 * refreshed overview.
 */
export function signOutMcp(server: string, revision: string): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('sign_out_mcp', { server, revision });
}

/**
 * T67: retry a failed sign-in, or reconnect an already-authorized server.
 * Returns the current status; with no stored tokens the host starts a fresh
 * interactive sign-in.
 */
export function retryMcpAuth(server: string, revision: string): Promise<McpAuthStatus> {
  return invoke<McpAuthStatus>('retry_mcp_auth', { server, revision });
}

/**
 * T67: subscribe to `mcp-auth-changed` events (main webview only). Returns the
 * unlisten function. The payload is secret-free (`{server, auth, auth_message}`).
 */
export function listenMcpAuthChanged(
  handler: (event: McpAuthChangedEvent) => void,
): Promise<UnlistenFn> {
  return listen<McpAuthChangedEvent>(MCP_AUTH_CHANGED_EVENT_NAME, (event) => handler(event.payload));
}

/**
 * T87: subscribe to `mcp-catalog-changed` events (main webview only). Returns
 * the unlisten function. The payload is secret-free (`{server, change,
 * generation, uri?}`); the UI refreshes the composer menu and MCP overview.
 */
export function listenMcpCatalogChanged(
  handler: (event: McpCatalogChangedEvent) => void,
): Promise<UnlistenFn> {
  return listen<McpCatalogChangedEvent>(MCP_CATALOG_CHANGED_EVENT_NAME, (event) =>
    handler(event.payload),
  );
}

// ---------------------------------------------------------------------------
// OpenCode MCP config import (T29)
// ---------------------------------------------------------------------------

/** One row of the OpenCode MCP import review (secret-free; key names only). */
export interface McpImportServerPreview {
  /** Validated overrides included in the import. */
  timeout?: McpTimeouts;
  /** Explicit, validated protocol from the reviewed file, if configured. */
  protocol?: McpProtocol;
  /** Exact OpenCode server key (the target `[mcp.servers.<name>]` key when importable). */
  name: string;
  /** `local` (stdio command) or `remote` (streamable HTTP endpoint). */
  kind: 'local' | 'remote';
  /** `command args…` for local, or the URL with userinfo/query/fragment stripped for remote. */
  summary: string;
  /** Names of environment variables that would be imported — never values. */
  env_keys: string[];
  /** Names of request headers that would be imported — never values. */
  header_keys: string[];
  enabled: boolean;
  /** False when the entry cannot be mapped to a valid TruongCode server config. */
  importable: boolean;
  /** The global config already has a server with this name (import replaces it completely). */
  replaces_existing: boolean;
  /** Blocking reasons first, then advisory notices (unsupported OpenCode fields). */
  notices: string[];
}

/**
 * Secret-free preview returned by `preview_opencode_mcp_import`: the user
 * explicitly picked this file; env/header values never leave the backend.
 */
export interface McpImportPreview {
  /** Single-use identity scoped to this review in the current window. */
  review_id: string;
  /** Canonical absolute path of the regular file that was read. */
  path: string;
  /** Basename for compact display. */
  file_name: string;
  servers: McpImportServerPreview[];
  /** File-level notices (skipped keys, legacy/native conflicts, …). */
  notices: string[];
}

/**
 * Result of `apply_opencode_mcp_import`. The apply is all-or-nothing: every
 * selected name must be importable, otherwise the command rejects and nothing
 * is written. `replaced` lists existing servers that were replaced wholesale.
 * The refreshed overview is fetched separately with `getSettingsOverview()`
 * (the apply response itself carries no server URLs or secrets).
 */
export interface McpImportApplyResult {
  imported: string[];
  replaced: string[];
}

/**
 * Native JSON/JSONC file picker for the explicit OpenCode MCP import (T29),
 * using `tauri-plugin-dialog` `open` and the existing `dialog:allow-open`
 * capability. Resolves to the chosen absolute path, or `null` when the user
 * cancels or outside Tauri. Dialog failures reject so the caller can toast
 * them; project `opencode.json` files are never scanned automatically.
 */
export function pickOpencodeMcpFile(): Promise<string | null> {
  return pickOpenCodeConfig('Import OpenCode MCP config');
}

async function pickOpenCodeConfig(title: string): Promise<string | null> {
  if (!isTauri()) {
    return null;
  }
  const { open } = await import('@tauri-apps/plugin-dialog');
  const selected = await open({
    directory: false,
    multiple: false,
    title,
    filters: [{ name: 'OpenCode config', extensions: ['json', 'jsonc'] }],
  });
  return typeof selected === 'string' && selected.trim().length > 0 ? selected : null;
}

/** Only these global preferences may appear in a model and summary review.
 * The picker path is used for preview only. Apply sends the native receipt. */
export type OpenCodeSettingKey =
  | 'default_agent' | 'default_model' | 'build_model' | 'plan_model' | 'explore_model' | 'general_model'
  | 'title_model' | 'compaction_model' | 'automatic' | 'background' | 'buffer' | 'keep_tokens';

export interface OpenCodeSettingsPreview {
  review_id: string;
  default_agent_notice?: 'policy' | 'route' | 'saved' | 'unsupported';
  choices: Array<{ key: OpenCodeSettingKey; value: string; current: string | null; ready: boolean }>;
  skipped: number;
  unchanged: number;
}

export function pickOpenCodeSettingsFile(): Promise<string | null> {
  return pickOpenCodeConfig('Choose OpenCode config');
}

export function previewOpenCodeSettings(workspacePath: string, path: string): Promise<OpenCodeSettingsPreview> {
  return invoke<OpenCodeSettingsPreview>('preview_opencode_settings', { workspacePath, path });
}

export function applyOpenCodeSettings(
  workspacePath: string, reviewId: string, selected: OpenCodeSettingKey[],
): Promise<SettingsOverview> {
  return invoke<SettingsOverview>('apply_opencode_settings', { workspacePath, reviewId, selected });
}

/**
 * Preview one explicitly chosen OpenCode `opencode.json`/`.jsonc` MCP import
 * (T29). Read-only: maps current `mcp.servers` + legacy V1 entries to
 * TruongCode configs and returns env/header key names only, sanitized remote
 * URLs and unsupported-field notices. Project files are never auto-read.
 */
export function previewOpencodeMcpImport(
  path: string, workspacePath: string, sessionId: string | null,
): Promise<McpImportPreview> {
  return invoke<McpImportPreview>('preview_opencode_mcp_import', { path, workspacePath, sessionId });
}

export function cancelOpencodeMcpImport(reviewId: string): Promise<void> {
  return invoke<void>('cancel_opencode_mcp_import', { reviewId });
}

/**
 * Apply the reviewed selection from an OpenCode config file. The host re-reads
 * and re-validates the file, replaces only the selected global servers,
 * reconnects MCP servers live (busy turns are refused) and resolves with the
 * imported/replaced names; callers refresh the overview separately. All-or-nothing.
 */
export function applyOpencodeMcpImport(
  reviewId: string,
  names: string[],
): Promise<McpImportApplyResult> {
  return invoke<McpImportApplyResult>('apply_opencode_mcp_import', { reviewId, names });
}

/**
 * Fork a session in the current workspace (T6.2). `sessionId` selects any
 * session in the workspace; `undefined`/`null` forks the active session. The
 * host copies the history with fresh message ids, makes the fork active and
 * resolves with a ready `WorkspaceSnapshot`; the source is untouched.
 */
export function forkSession(sessionId?: string | null): Promise<WorkspaceSnapshot> {
  return invoke<WorkspaceSnapshot>('fork_session', { sessionId: sessionId ?? null });
}

/**
 * T36: fork the transcript through the end of the turn that contains
 * `messageId` into a new top-level session and open it. `sessionId` selects
 * the source session in the current workspace. The host copies the prefix
 * with fresh message ids (the source is untouched), makes the fork active and
 * resolves with a ready snapshot. Refused cleanly while a turn is running.
 */
export function forkSessionFromMessage(
  sessionId: string,
  messageId: string,
): Promise<WorkspaceSnapshot> {
  return invoke<WorkspaceSnapshot>('fork_session_from_message', { sessionId, messageId });
}

/** Both message fields are null for a full copy. Otherwise the named
 * request is excluded from the fork and reviewed for an unsent draft. */
export interface SessionForkRequest {
  workspace: string;
  session_id: string;
  session_created_at: number;
  message_id: string | null;
  message_created_at: number | null;
}

export interface SessionForkPreview {
  ticket: string;
  copied_messages: number;
  prompt: MessageDto | null;
}

export function prepareSessionFork(request: SessionForkRequest): Promise<SessionForkPreview> {
  return invoke('prepare_session_fork', { request });
}

export function confirmSessionFork(ticket: string): Promise<WorkspaceSnapshot> {
  return invoke('confirm_session_fork', { ticket });
}

export function discardSessionFork(ticket: string): Promise<void> {
  return invoke('discard_session_fork', { ticket });
}

export type RewindAction = 'restore' | 'recreate' | 'remove' | 'absent';

export interface SessionRewindPreview {
  ticket: string;
  removed_messages: number;
  files: { path: string; action: RewindAction }[];
  /** A distinct reviewed mode even if the file-aware result would be empty. */
  keeps_files?: true;
}

/** A Redo receipt contains only the inverse file list and saved message
 * count. Removed messages and file data stay in the native recovery buffer. */
export interface TurnRedoPreview {
  ticket: string;
  restored_messages: number;
  files: SessionRewindPreview['files'];
  keeps_files?: true;
}

export interface TurnUndoResult {
  snapshot: WorkspaceSnapshot;
  redo: TurnRedoPreview;
}

export function prepareSessionTurnUndo(
  sessionId: string, messageId: string, expectedWorkspace: string,
  keep?: { sessionCreatedAt: number; messageCreatedAt: number; sha256: string },
): Promise<SessionRewindPreview> {
  // Leave out the ordinary required field entirely in the new mode.
  // A client running against a legacy host must fail before file review.
  return invoke<SessionRewindPreview>('prepare_session_turn_undo', {
    sessionId, messageId, ...(keep ? { keepFiles: { expectedWorkspace, ...keep } } : { expectedWorkspace }),
  });
}

export function undoSessionTurn(
  sessionId: string, messageId: string, ticket: string, keepFiles = false,
): Promise<TurnUndoResult> {
  return invoke<TurnUndoResult>('undo_session_turn', {
    sessionId, messageId, ...(keepFiles ? { keepFiles: { ticket } } : { ticket }),
  });
}

export function redoSessionTurn(sessionId: string, ticket: string, keepFiles = false): Promise<WorkspaceSnapshot> {
  return invoke<WorkspaceSnapshot>('redo_session_turn', {
    sessionId, ...(keepFiles ? { keepFiles: { ticket } } : { ticket }),
  });
}

export function discardTurnRedo(ticket: string): Promise<void> {
  return invoke<void>('discard_turn_redo', { ticket });
}

/** A review carries the exact saved row count and visible project-relative
 * paths. File contents, snapshots and messages stay in the host. */
export function prepareSessionRewind(
  sessionId: string, messageId: string, expectedWorkspace: string,
): Promise<SessionRewindPreview> {
  return invoke<SessionRewindPreview>('prepare_session_rewind', { sessionId, messageId, expectedWorkspace });
}

export function discardSessionRewind(ticket: string): Promise<void> {
  return invoke<void>('discard_session_rewind', { ticket });
}

/** Remove this turn and all later history, restoring only the reviewed
 * paths. The host rechecks ownership and consumes the single-use ticket. */
export function rewindSessionToMessage(
  sessionId: string, messageId: string, ticket: string,
): Promise<WorkspaceSnapshot> {
  return invoke<WorkspaceSnapshot>('rewind_session_to_message', { sessionId, messageId, ticket });
}

/** Metadata only. The exact members of a deletion and their ownership
 * must remain unchanged through confirmation and the Undo window. */
export type DeleteIdentity = Pick<SessionDto, 'id' | 'parent_id' | 'created_at' | 'updated_at' | 'title'>;
export interface SessionDeleteRequest {
  workspace: string;
  members: DeleteIdentity[];
  parents: DeleteIdentity[];
}

/** Only a short-lived opaque token crosses back to the main window. */
export function prepareSessionDelete(
  sessionId: string, review: SessionDeleteRequest, pendingReviewId: string | null,
): Promise<string> {
  return invoke<string>('prepare_session_delete', { sessionId, review, pendingReviewId });
}

export function discardSessionDelete(reviewId: string): Promise<void> {
  return invoke<void>('discard_session_delete', { reviewId });
}

/** The host repeats the workspace, history, family and idle checks before deleting. */
export function deleteSession(sessionId: string, reviewId: string): Promise<WorkspaceSnapshot> {
  return invoke<WorkspaceSnapshot>('delete_session', { sessionId, reviewId });
}

/**
 * Resolve a native-picker file path into a `/`-separated path relative to the
 * active workspace (T6.2 composer attach). Canonicalized containment rejects
 * paths outside the workspace, missing paths and the workspace folder itself.
 */
export function workspaceRelativePath(path: string): Promise<string> {
  return invoke<string>('workspace_relative_path', { path });
}

/**
 * Export a session as pretty-printed, deterministic JSON: session metadata,
 * workspace path and every stored message with its parts. No `exported_at` is
 * added, so unchanged sessions export byte-identically. Pass a workspace
 * session id to export a non-active row; omit/`null` exports the active session.
 */
export function exportSessionJson(sessionId?: string): Promise<string> {
  return invoke<string>('export_session_json', { sessionId: sessionId ?? null });
}

export interface SessionExportTarget {
  sessionId: string;
  workspace: string;
  createdAt: number;
}

/** A recorded chat can only be exported in full by a native file save. */
export const RECORDED_SESSION_EXPORT = 'Save the session as JSON to include recordings.';

export function saveRecordedSessionJson({ sessionId, workspace, createdAt }: SessionExportTarget): Promise<string | null> {
  return invoke<string | null>('save_recorded_session_json', { sessionId, workspace, createdAt });
}

/** The host projects text and owns both the destination picker and the write. */
export function saveSessionMarkdown({ sessionId, workspace, createdAt }: SessionExportTarget): Promise<string | null> {
  return invoke<string | null>('save_session_markdown', { sessionId, workspace, createdAt });
}

/** Project the saved conversation in native code. Only a selected path or cancellation comes back. */
export function saveOpenCodeSession({ sessionId, workspace, createdAt }: SessionExportTarget, sanitize: boolean) {
  return invoke<string | null>('save_opencode_session', { sessionId, workspace, createdAt, sanitize });
}

/** Non-restorable structural diagnostics. Never request the full export for this action. */
export function exportSanitizedSessionJson(sessionId: string): Promise<string> {
  return invoke<string>('export_sanitized_session_json', { sessionId });
}

/**
 * Native save dialog for a session JSON export (T20), via
 * `tauri-plugin-dialog`'s `save` and the `dialog:allow-save` capability.
 * Resolves to the chosen absolute file path, or `null` when the user cancels
 * or outside Tauri (plain browser preview). Dialog/plugin failures reject so
 * the caller can toast them (unlike the best-effort open pickers).
 */
export async function pickSessionExportPath(defaultPath: string): Promise<string | null> {
  if (!isTauri()) {
    return null;
  }
  const { save } = await import('@tauri-apps/plugin-dialog');
  const selected = await save({
    title: 'Save session JSON',
    defaultPath,
    filters: [{ name: 'JSON', extensions: ['json'] }],
  });
  return typeof selected === 'string' && selected.trim().length > 0 ? selected : null;
}

/**
 * Atomically write a session export JSON payload (from `exportSessionJson`)
 * to the path chosen in the native save dialog. Rust validates the absolute
 * `.json` path/payload and resolves with the final path (`.json` appended when
 * the picker omitted it). No generic filesystem plugin is involved.
 */
export function writeSessionExport(path: string, json: string): Promise<string> {
  return invoke<string>('write_session_export', { path, json });
}

/**
 * Native open dialog for a session JSON export (T58), via
 * `tauri-plugin-dialog`'s `open` and the existing `dialog:allow-open`
 * capability. Resolves to the chosen absolute `.json` path, or `null` when the
 * user cancels or outside Tauri (plain browser preview). Dialog/plugin failures
 * reject so the caller can toast them.
 */
export async function pickSessionImportPath(fromOpencode = false): Promise<string | null> {
  if (!isTauri()) {
    return null;
  }
  const { open } = await import('@tauri-apps/plugin-dialog');
  const selected = await open({
    title: fromOpencode ? 'Import OpenCode conversation (text only)' : 'Import session JSON',
    multiple: false,
    directory: false,
    filters: [{ name: 'JSON', extensions: ['json'] }],
  });
  return typeof selected === 'string' && selected.trim().length > 0 ? selected : null;
}

/** A picker is bound to the displayed project and chat, including a new draft. */
export interface SessionImportOwner {
  workspacePath: string;
  sessionId: string | null;
}

/** Native code retains the selected file. Only counts and an opaque ticket
 * cross the bridge until the user confirms the import. */
export interface OpenCodeImportReview {
  ticket: string;
  messages: number;
  images: number;
  documents: number;
  recordings?: number;
  attachmentBytes: number;
}

export function reviewOpenCodeImport(owner: SessionImportOwner): Promise<OpenCodeImportReview | null> {
  return invoke<OpenCodeImportReview | null>('review_opencode_import', { owner });
}

export function confirmOpenCodeImport(owner: SessionImportOwner, ticket: string): Promise<WorkspaceSnapshot> {
  return invoke<WorkspaceSnapshot>('confirm_opencode_import', { owner, ticket });
}

export function cancelOpenCodeImport(ticket: string): Promise<void> {
  return invoke<void>('cancel_opencode_import', { ticket });
}

/**
 * Import a session export file as a brand-new session in the current workspace
 * (T58). Rust validates the absolute `.json` path / bounded payload, creates
 * fresh ids, imports the selected format, opens the new thread and resolves with the
 * ready `WorkspaceSnapshot` (same shape as `fork_session`). The source file is
 * only read; no generic filesystem plugin is involved.
 */
export function importSessionFile(
  path: string, fromOpencode = false, owner?: SessionImportOwner,
): Promise<WorkspaceSnapshot> {
  return invoke<WorkspaceSnapshot>('import_session_file', {
    path, ...(fromOpencode ? { fromOpencode } : {}), ...(owner ? { owner } : {}),
  });
}

/** Resolve up to ten distinct chat IDs in a single bounded native lookup. */
export function closedChatOwners(sessionIds: string[]): Promise<ClosedChatOwner[]> {
  return invoke<ClosedChatOwner[]>('closed_chat_owners', { sessionIds });
}

/**
 * Open a session from any workspace. When the session belongs to another
 * project the host rebuilds the runtime for that project first; resolves with
 * the ready `WorkspaceSnapshot` (same shape as `open_workspace`).
 */
export function openSessionAnywhere(
  sessionId: string,
  expected?: { expectedWorkspace: string; expectedCreatedAt: number; expectedArchived?: true | 'legacy' },
): Promise<WorkspaceSnapshot> {
  return invoke<WorkspaceSnapshot>('open_session_anywhere', expected
    ? {
      sessionId, expectedWorkspace: expected.expectedWorkspace, expectedCreatedAt: expected.expectedCreatedAt,
      ...(expected.expectedArchived !== undefined ? { expectedArchived: expected.expectedArchived } : {}),
    }
    : { sessionId });
}

/**
 * T89: valid targets for moving `sessionId` — every known project root and
 * Git worktree (of any known project), grouped by project, with the moved
 * session's current workspace flagged `is_current`.
 */
export function listMoveTargets(sessionId: string): Promise<MoveTargets> {
  return invoke<MoveTargets>('move_session_targets', { sessionId });
}

export interface SessionMovePreview {
  review_id: string;
  session_id: string;
  title: string;
  source: string;
  destination: string;
  branch: string | null;
  workers: number;
  snapshots: number;
}

export function prepareSessionMove(
  sessionId: string, workspacePath: string, proposalId?: string,
): Promise<SessionMovePreview> {
  return invoke<SessionMovePreview>('prepare_session_move', {
    sessionId, workspacePath, ...(proposalId ? { proposalId } : {}),
  });
}

export function discardSessionMove(reviewId: string): Promise<void> {
  return invoke<void>('discard_session_move', { reviewId });
}

/**
 * T89: move an idle session (and its subagent children) to a known project
 * workspace or worktree. The host validates the target against the move
 * catalog, refuses a running session with `Turn is running. Stop it first,
 * then move the session.` without cancelling any turn, detaches old-workspace
 * snapshot rows and resolves with the refreshed `WorkspaceSnapshot`. An active
 * displayed session keeps its id and transcript and its display runtime is
 * rebuilt for the target; background moves leave the display untouched.
 */
export function moveSession(
  sessionId: string,
  workspacePath: string,
  reviewId: string,
): Promise<WorkspaceSnapshot> {
  return invoke<WorkspaceSnapshot>('move_session', { sessionId, workspacePath, reviewId });
}

export function listModels(): Promise<ModelDto[]> {
  return invoke<ModelDto[]>('list_models');
}

/** Create a new empty session and make it active. */
export function newSession(): Promise<SessionDetail> {
  return invoke<SessionDetail>('new_session');
}

/**
 * T71: enter the ephemeral new-thread composer **without** creating a session
 * row. The host clears its displayed session and returns the ready
 * `WorkspaceSnapshot` (`session: null`; a running turn stays alive in the
 * background as `busy: true` + `running_session_id`). The first `send_prompt`
 * creates the real session on demand.
 */
export function beginNewThread(): Promise<WorkspaceSnapshot> {
  return invoke<WorkspaceSnapshot>('begin_new_thread');
}

/**
 * T71: ids of abandoned empty sessions — top-level, childless, default title,
 * zero persisted messages — that the UI may hide and safely prune.
 */
export function listEmptySessions(): Promise<string[]> {
  return invoke<string[]>('list_empty_sessions');
}

/**
 * Remove only unheld, abandoned chats in the project that supplied the keep
 * list. A changed project or busy host skips cleanup and returns no IDs.
 */
export function pruneEmptySessions(keepIds: readonly string[], expectedWorkspace: string): Promise<string[]> {
  return invoke<string[]>('prune_empty_sessions', { keepIds, expectedWorkspace });
}

export type SessionLoadNode = Pick<SessionDto, 'id' | 'created_at' | 'parent_id'>;

/** Both paths include the selected endpoint and end at the same primary. */
export interface SessionLoadWorker {
  from: readonly SessionLoadNode[];
  to: readonly SessionLoadNode[];
}

export interface SessionLoadTarget {
  workspace: string;
  created_at: number;
  parent_id: string | null;
  worker?: SessionLoadWorker;
}

/** Switch only to the exact chat reviewed in the displayed workspace. */
export function loadSession(sessionId: string, target: SessionLoadTarget): Promise<SessionDetail> {
  return invoke<SessionDetail>('load_session', { sessionId, target });
}

/** Open a directly related local chat only while both endpoints still match. */
export function loadForkRelative(sessionId: string, fromSessionId: string, workspace: string): Promise<SessionDetail> {
  return invoke<SessionDetail>('load_fork_relative', { sessionId, fromSessionId, workspace });
}

/** Confirm a missing saved model for this exact chat, without changing defaults. */
export interface ModelFallbackInput {
  created_at: number;
  saved_model: string;
  provider: string;
}

/** Rebuild the runtime for another catalog model; keeps the workspace and active session. */
export function setModel(
  modelId: string,
  preset?: { session_id: string | null; workspace: string; provider: string; effort: ReasoningVariantId },
  target?: EffortTarget,
  fallback?: ModelFallbackInput,
  picker?: PickerReceipt,
): Promise<WorkspaceSnapshot> {
  return invoke<WorkspaceSnapshot>('set_model', {
    modelId, ...(preset ? { preset } : {}), ...(target ? { target } : {}),
    ...(fallback ? { fallback } : {}), ...(picker ? { picker } : {}),
  });
}

/**
 * T65: select the primary agent for the active chat (`'build'` or a loaded
 * custom primary agent's name). Idle-only — the host refuses cleanly with
 * `Finish the running turn before switching agents.` while a turn runs and
 * leaves the current selection untouched. The per-chat selection is persisted
 * in the backend and survives reload/restart; the returned snapshot reports
 * the effective model (`model_id`) for a custom agent's `model` override.
 */
export function setAgent(agentId: string, target?: EffortTarget, picker?: PickerReceipt): Promise<WorkspaceSnapshot> {
  return invoke<WorkspaceSnapshot>('set_agent', {
    agentId, ...(target ? { target } : {}), ...(picker ? { picker } : {}),
  });
}

/** The displayed chat or a pending new thread, with any primary agent's model override. */
export interface EffortTarget {
  session_id: string | null;
  workspace: string;
  agent: string;
  model: string;
}

/** A local draft can restore display settings without changing global defaults. */
export interface NewThreadSelection {
  model_id: string;
  agent: string;
  effective_model_id?: string;
  effort?: ReasoningVariantId;
}

export function restoreNewThreadSelection(
  target: EffortTarget,
  selection: NewThreadSelection,
): Promise<WorkspaceSnapshot> {
  return invoke<WorkspaceSnapshot>('restore_new_thread_selection', { target, selection });
}

/** Default is sent as null. Older callers can omit the target entirely. */
export function setReasoningEffort(
  effort: ReasoningEffort | 'default' | null,
  target?: EffortTarget,
  picker?: PickerReceipt,
): Promise<WorkspaceSnapshot> {
  return invoke<WorkspaceSnapshot>('set_reasoning_effort', {
    effort: effort === 'default' ? null : effort,
    ...(target ? { target } : {}), ...(picker ? { picker } : {}),
  });
}

/** Only the workspace dialog can explicitly confirm stopping the displayed run. */
export function openWorkspace(path: string, confirmedTurn?: string): Promise<WorkspaceSnapshot> {
  return invoke<WorkspaceSnapshot>('open_workspace', confirmedTurn ? { path, confirmedTurn } : { path });
}

// ---------------------------------------------------------------------------
// Git worktrees (T37)
// ---------------------------------------------------------------------------

/**
 * Worktrees of the Git repository containing the active workspace. Rejects
 * with `Not a git repository.` for a plain folder, `Bare Git repositories are
 * not supported for worktrees.` for a bare repository.
 */
export function listWorktrees(): Promise<WorktreeList> {
  return invoke<WorktreeList>('list_worktrees');
}

/** Keep a checkout selection separate from the unrestricted user folder picker. */
export async function openWorktree(path: string, expectedWorkspace: string, reviewId?: string): Promise<WorkspaceSnapshot> {
  if (!validNativeTicket(reviewId) || !path || !expectedWorkspace || path === expectedWorkspace) {
    throw Error('This checkout changed or is no longer available. Refresh worktrees and try again.');
  }
  return invoke<WorkspaceSnapshot>('open_worktree', { path, expectedWorkspace, reviewId });
}

/** Host-verified physical checkout. Paths alone can be reused after removal. */
export interface DraftCheckout {
  repo_root: string;
  path: string;
  project_id: string;
  checkout_id: string;
}

export function draftCheckout(expectedWorkspace: string): Promise<DraftCheckout> {
  return invoke<DraftCheckout>('draft_checkout', { expectedWorkspace });
}

export function restoreDraftCheckout(source: DraftCheckout, target: DraftCheckout): Promise<WorkspaceSnapshot> {
  return invoke<WorkspaceSnapshot>('restore_draft_checkout', { source, target });
}

/**
 * Create worktree `name` (branch `truongcode/<name>`) in the app data folder.
 * `base` is `null`/blank for the active checkout's HEAD or an existing local
 * branch name. Resolves with the new row and the one-shot startup script
 * outcome (the script runs server-side before this resolves; failures never
 * undo the worktree). Switch to it with a fresh `openWorktree` review.
 */
export async function createWorktree(
  expectedWorkspace: string,
  name: string,
  base: string | null,
  creationId: string,
  commit: string,
): Promise<WorktreeCreateResult> {
  if (!expectedWorkspace || !name || !validNativeTicket(creationId) || !validWorktreeCommit(commit)) {
    throw Error('Review the base commit and startup script again before creating this worktree.');
  }
  return invoke<WorktreeCreateResult>('create_worktree', { expectedWorkspace, name, base, creationId, commit });
}

export function validWorktreeCommit(commit: unknown): commit is string {
  return typeof commit === 'string' && /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/.test(commit) && !/^0+$/.test(commit);
}

/**
 * Remove a worktree reported by `listWorktrees`. Never forced: dirty/untracked
 * worktrees, the main checkout, the active worktree and locked worktrees are
 * refused with clean errors. The branch is kept. Resolves with the refreshed
 * inventory.
 */
export function removeWorktree(path: string): Promise<WorktreeList> {
  return invoke<WorktreeList>('remove_worktree', { path });
}

/**
 * T48: project-level worktree settings (startup script) for the active
 * repository. Rejects with `Not a git repository.` for a plain folder.
 */
export function getWorktreeSettings(): Promise<WorktreeSettings> {
  return invoke<WorktreeSettings>('get_worktree_settings');
}

/**
 * T48: save the project-level worktree startup script for the active
 * repository (blank clears it). Preserves every other `opencode.toml` key;
 * invalid scripts reject with clean validation copy.
 */
export function setWorktreeStartup(script: string): Promise<WorktreeSettings> {
  return invoke<WorktreeSettings>('set_worktree_startup', { script });
}

// ---------------------------------------------------------------------------
// Guided first-run setup commands
// ---------------------------------------------------------------------------

/** Providers/models, workspace to prefill and key detection for onboarding. */
export function getSetupInfo(): Promise<SetupInfo> {
  return invoke<SetupInfo>('get_setup_info');
}

/** A short-lived review of the exact destination for a model setup change. */
export interface ModelSetupReview {
  review_id: string;
  model_id: string;
  provider: string;
  origin: string;
  env_only?: boolean;
  key_source: KeySource;
  key_required: boolean;
}

export function prepareModelSetup(
  modelId: string,
  provider: string,
  target: EffortTarget,
): Promise<ModelSetupReview> {
  return invoke<ModelSetupReview>('prepare_model_setup', { modelId, provider, target });
}

export function completeModelSetup(reviewId: string, apiKey?: string): Promise<WorkspaceSnapshot> {
  return invoke<WorkspaceSnapshot>('complete_model_setup', {
    reviewId, ...(apiKey ? { apiKey } : {}),
  });
}

export function cancelModelSetup(reviewId: string): Promise<void> {
  return invoke<void>('cancel_model_setup', { reviewId });
}

/** Public catalog requests never accept a URL or API key from the client. */
export function previewProviderModels(provider: string, target: EffortTarget): Promise<ProviderModelReview> {
  return invoke<ProviderModelReview>('preview_provider_models', { provider, target });
}

export function addProviderModel(reviewId: string, modelId: string): Promise<ProviderModelResult> {
  return invoke<ProviderModelResult>('add_provider_model', { reviewId, modelId });
}

export function cancelProviderModels(reviewId: string): Promise<void> {
  return invoke<void>('cancel_provider_models', { reviewId });
}

export function discoverCustomModels(request: DiscoveryRequest): Promise<DiscoveryPreview> {
  return invoke<DiscoveryPreview>('discover_custom_models', {
    baseUrl: request.baseUrl,
    format: request.format,
    apiKey: request.apiKey,
  });
}

/**
 * Finish onboarding in one call: saves a pasted key (when given) and the
 * chosen model + safe default permissions in the global config, then opens the
 * workspace with that model. Returns the ready `WorkspaceSnapshot`.
 */
export function completeSetup(args: CompleteSetupArgs): Promise<WorkspaceSnapshot> {
  return invoke<WorkspaceSnapshot>('complete_setup', {
    provider: args.provider,
    model: args.model,
    apiKey: args.apiKey,
    workspace: args.workspace,
    customProvider: args.customProvider ?? null,
    ...(args.routeRevision !== undefined ? { routeRevision: args.routeRevision } : {}),
  });
}

/**
 * Native folder picker via `tauri-plugin-dialog` (capabilities grant only
 * `dialog:allow-open` + `dialog:allow-save`; T20 adds the save picker below).
 * Resolves to the chosen directory, or `null` when the
 * user cancels or when running outside Tauri (plain browser preview) — callers
 * keep the editable path field either way.
 */
export async function pickWorkspaceDirectory(): Promise<string | null> {
  return pickDirectory('Choose a workspace folder');
}

export async function pickMcpDirectory(): Promise<string | null> {
  return pickDirectory('Choose a working directory for this local server');
}

async function pickDirectory(title: string): Promise<string | null> {
  if (!isTauri()) {
    return null;
  }
  try {
    const { open } = await import('@tauri-apps/plugin-dialog');
    const selected = await open({
      directory: true,
      multiple: false,
      title,
    });
    return typeof selected === 'string' && selected.trim().length > 0 ? selected : null;
  } catch {
    return null;
  }
}

/**
 * Native file picker for the composer's `+` → `Attach file…` action (T6.2).
 * Uses the same `tauri-plugin-dialog` `open` command and `dialog:allow-open`
 * capability as the folder picker. Resolves to the chosen absolute file path,
 * or `null` when the user cancels or outside Tauri (plain browser preview —
 * callers fall back to the `@` context picker).
 */
export async function pickWorkspaceFile(): Promise<string | null> {
  if (!isTauri()) {
    return null;
  }
  try {
    const { open } = await import('@tauri-apps/plugin-dialog');
    const selected = await open({
      directory: false,
      multiple: false,
      title: 'Attach a workspace file',
    });
    return typeof selected === 'string' && selected.trim().length > 0 ? selected : null;
  } catch {
    return null;
  }
}

/**
 * Native multi-select image picker for the composer's `+` → `Attach image…`
 * action (T34). Uses `tauri-plugin-dialog` `open` with image filters and the
 * existing `dialog:allow-open` capability. Resolves to the chosen absolute
 * paths, or `[]` when the user cancels or outside Tauri (plain browser preview
 * falls back to the composer's hidden `<input type="file">`).
 */
export async function pickImageFiles(): Promise<string[]> {
  if (!isTauri()) {
    return [];
  }
  try {
    const { open } = await import('@tauri-apps/plugin-dialog');
    const selected: unknown = await open({
      directory: false,
      multiple: true,
      title: 'Attach images',
      filters: [{ name: 'Images', extensions: ['png', 'jpg', 'jpeg', 'webp', 'gif'] }],
    });
    if (typeof selected === 'string') {
      return selected.trim().length > 0 ? [selected] : [];
    }
    if (Array.isArray(selected)) {
      return selected.filter(
        (path): path is string => typeof path === 'string' && path.trim().length > 0,
      );
    }
    return [];
  } catch {
    return [];
  }
}

/**
 * Read one dialog-selected image file into validated base64 for composer
 * staging. The host rejects non-image paths, relative paths, unreadable or
 * oversized files and content that does not match its extension; errors are
 * clean strings safe to toast. Local Tauri command only (not exposed remotely).
 */
export function readImageAttachment(path: string): Promise<ReadImageAttachment> {
  return invoke<ReadImageAttachment>('read_image_attachment', { path });
}

/**
 * Native multi-select PDF picker for the composer's `+` → `Attach PDF…`
 * action (T115). Uses `tauri-plugin-dialog` `open` with a `.pdf` filter and
 * the existing `dialog:allow-open` capability. Resolves to the chosen absolute
 * paths, or `[]` when the user cancels or outside Tauri (plain browser preview
 * falls back to the composer's hidden `.pdf` file input).
 */
export async function pickPdfFiles(): Promise<string[]> {
  if (!isTauri()) {
    return [];
  }
  try {
    const { open } = await import('@tauri-apps/plugin-dialog');
    const selected: unknown = await open({
      directory: false,
      multiple: true,
      title: 'Attach PDFs',
      filters: [{ name: 'PDF documents', extensions: ['pdf'] }],
    });
    if (typeof selected === 'string') {
      return selected.trim().length > 0 ? [selected] : [];
    }
    if (Array.isArray(selected)) {
      return selected.filter(
        (path): path is string => typeof path === 'string' && path.trim().length > 0,
      );
    }
    return [];
  } catch {
    return [];
  }
}

/**
 * Read one dialog-selected PDF file into validated base64 for composer
 * staging (T115). The host rejects non-PDF paths, relative paths, unreadable
 * or oversized files and content without a `%PDF-` header; errors are clean
 * strings safe to toast. Local Tauri command only (not exposed remotely).
 */
export function readPdfAttachment(path: string): Promise<ReadPdfAttachment> {
  return invoke<ReadPdfAttachment>('read_pdf_attachment', { path });
}

export async function pickRecordingFiles(): Promise<string[]> {
  if (!isTauri()) return [];
  const { open } = await import('@tauri-apps/plugin-dialog');
  const selected = await open({
    directory: false,
    multiple: true,
    title: 'Attach audio or video',
    filters: [{ name: 'Audio and video', extensions: RECORDING_EXTENSIONS }],
  });
  return (Array.isArray(selected) ? selected : [selected]).filter(
    (path): path is string => typeof path === 'string' && !!path.trim(),
  );
}

export function readRecordingAttachment(path: string): Promise<ReadRecordingAttachment> {
  return invoke<ReadRecordingAttachment>('read_recording_attachment', { path });
}

export interface ChatRecordingRequest {
  target: RequestDraftTarget;
  /** Index among all stored message parts, including text and other media. */
  ordinal: number;
  sha256: string;
  mediaType: RecordingMime;
  name: string;
}

/** Request just the reviewed attachment. No file path or content is sent. */
export function readChatRecording({
  target, ordinal, sha256, mediaType, name,
}: ChatRecordingRequest): Promise<ReadRecordingAttachment> {
  return invoke<ReadRecordingAttachment>('read_chat_recording', { target, ordinal, sha256, mediaType, name });
}

export function inspectRecordingAttachment(name: string, data: string): Promise<RecordingDetails> {
  return invoke<RecordingDetails>('inspect_recording_attachment', { name, data });
}

/**
 * Built-in + custom slash commands and `@` workspace files for the composer
 * menu. Reuses the terminal UI's command registry and `.gitignore`-aware file
 * walker; rejects with the clean startup error when no runtime is available.
 */
export function getComposerMenu(): Promise<ComposerMenu> {
  return invoke<ComposerMenu>('get_composer_menu');
}

/** Opaque, short-lived reference. The workbench never receives a resource
 * URI, MCP App HTML, private metadata or raw tool input. */
export interface McpAppLink {
  id: string;
  session_id: string;
  message_id: string;
  call_id: string;
  tool: string;
  server: string;
  remaining_ms: number;
}

export function listMcpAppViews(sessionId: string): Promise<McpAppLink[]> {
  return invoke<McpAppLink[]>('list_mcp_app_views', { sessionId });
}

export function openMcpAppView(sessionId: string, viewId: string): Promise<void> {
  return invoke<void>('open_mcp_app_view', { sessionId, viewId });
}

/** Only opaque tickets travel on this per-preview channel. The trusted
 * main window explicitly asks to inspect an individual request. */
export interface McpAppNotice {
  message: string | null;
  context: string | null;
  closed: boolean;
}

export interface McpAppDetails {
  id: string;
  view_id: string;
  session_id: string;
  server: string;
  tool: string;
  model: string;
  agent: string;
  mode: AgentMode;
  context: boolean;
  text: string;
  images: ImageAttachmentInput[];
}

export function openMcpAppChat(
  sessionId: string, viewId: string, receive: (notice: McpAppNotice) => void,
): Promise<void> {
  return invoke('open_mcp_app_chat', { sessionId, viewId, notices: new Channel(receive) });
}

export function inspectMcpAppRequest(id: string): Promise<McpAppDetails> {
  return invoke('inspect_mcp_app_request', { id });
}

export function resolveMcpAppRequest(
  id: string, action: 'decline' | 'send' | 'attach', contextId?: string,
): Promise<void> {
  return invoke('resolve_mcp_app_request', contextId ? { id, action, contextId } : { id, action });
}

export function listMcpSkillMentions(expectedWorkspace: string): Promise<McpSkillMentions> {
  return invoke<McpSkillMentions>('list_mcp_skill_mentions', { expectedWorkspace });
}

/** Workbench cache only. Prompt list changes do not require a workspace scan. */
export function listMcpPrompts(expectedWorkspace: string): Promise<ComposerMcpPrompt[]> {
  return invoke<ComposerMcpPrompt[]>('list_mcp_prompts', { expectedWorkspace });
}

/**
 * T57: invoke one connected MCP prompt (`prompts/get`) and return the rendered
 * prompt text ready to send as the next user prompt. `arguments` maps declared
 * prompt argument names to string values; missing required or unknown arguments,
 * unknown prompts/servers and transport failures reject with clean error strings.
 */
export function invokeMcpPrompt(
  expectedWorkspace: string,
  expected: ComposerMcpPrompt,
  args: Record<string, string>,
): Promise<McpPromptResult> {
  return invoke<McpPromptResult>('invoke_mcp_prompt', { expectedWorkspace, expected, arguments: args });
}

/** The visible provider route and the exact chat beneath any agent model override. */
export interface CompactTarget {
  chat: EffortTarget;
  created_at: number;
  session_model: string;
  mode: AgentMode;
}

/**
 * Compact the active session's conversation context now (`/compact`).
 * Resolves to `true` when a new summary was written and `false` when there was
 * nothing left to compact; rejects with a clean string while a turn is running
 * or before a session exists. Call `bootstrap()` afterwards to show the notice.
 */
export function compactNow(target: CompactTarget): Promise<boolean> {
  return invoke<boolean>('compact_now', { target });
}

/** Restore the latest snapshot of the active (or given) session. Pass `null` for the active session. */
export function undoSnapshot(sessionId: string | null = null): Promise<UndoResult> {
  return invoke<UndoResult>('undo_snapshot', { sessionId });
}

/**
 * T58: redo the most recently undone snapshot of the active (or given)
 * session. Pass `null` for the active session. Restores the pre-undo state,
 * pushes the paired snapshot back onto the undo stack and resolves with the
 * same `UndoResult` shape plus the remaining stack depths. Rejects with
 * `Nothing to redo.` when the redo stack is empty/invalidated.
 */
export function redoSnapshot(sessionId: string | null = null): Promise<UndoResult> {
  return invoke<UndoResult>('redo_snapshot', { sessionId });
}

/**
 * T30: bounded, read-only review of the active (or given) session's changes —
 * earliest snapshot tree (baseline) → current workspace, scoped to the union of
 * paths the session's snapshots recorded. Pass `null` for the active session.
 */
export function reviewSession(sessionId: string | null = null): Promise<SessionReview> {
  return invoke<SessionReview>('review_session', { sessionId });
}

/**
 * T68: source-aware review. `source` defaults to `session` (the T30 snapshot
 * review); `uncommitted` reviews the Git working tree vs `HEAD`; `branch`
 * reviews the working tree vs the merge base of `base` (or the auto-detected
 * base when `null`) and `HEAD`. `committed` compares `HEAD` with the same merge
 * base. `base` is ignored for `session` and `uncommitted` reviews, and
 * `sessionId` defaults to the active session.
 *
 * T102: `ignoreWhitespace` (optional, default `false`) asks the host for
 * `git diff --ignore-all-space` on the Git sources (`uncommitted`, `branch`, `committed`).
 * the session snapshot source has no whitespace filter and rejects the flag
 * cleanly (the UI disables the toggle for Session).
 */
export function reviewChanges(
  source: ReviewSource = 'session',
  base: string | null = null,
  sessionId: string | null = null,
  ignoreWhitespace = false,
  filesTarget?: FilesReviewTarget,
  expectedWorkspace?: string,
): Promise<SessionReview> {
  if ((expectedWorkspace !== undefined && (!expectedWorkspace || filesTarget)) ||
      (source === 'committed' && (filesTarget || (base !== null && !reviewRef(base))))) {
    return Promise.reject(new Error(reviewChanged));
  }
  const response = invoke<SessionReview>('review_changes', {
    source,
    base,
    sessionId,
    ignoreWhitespace,
    ...(filesTarget ? { filesTarget } : {}),
    ...(expectedWorkspace !== undefined ? { expectedWorkspace } : {}),
  });
  if (expectedWorkspace === undefined) return response;
  return response.then((review) => {
    const expectedId = sessionId ?? '00000000-0000-0000-0000-000000000000';
    if (review?.session_id !== expectedId || review.source !== source) {
      throw new Error('This result belongs to a different review. Refresh Review and try again.');
    }
    if (review.ignore_whitespace !== ignoreWhitespace || !validNativeTicket(review.review_ticket) ||
        (reviewUsesBase(source) && base !== null && review.base !== base) ||
        (source === 'committed' && !committedReview(review, base, ignoreWhitespace)) ||
        (review.page !== undefined && (!validReviewPage(review) || review.page.number !== 1))) {
      throw new Error(reviewChanged);
    }
    return review;
  });
}

const reviewChanged = 'The review changed. Refresh Review and try again.';

type PagedReview = SessionReview & { page: NonNullable<SessionReview['page']>; review_ticket: string };

function validReviewPage(review: SessionReview): review is PagedReview {
  const count = (n: number) => Number.isSafeInteger(n) && n >= 0;
  const path = (s: string) => typeof s === 'string' && !!s && !/^[a-z]:|[\\\0]/i.test(s) &&
    s.split('/').every(part => !!part && part !== '.' && part !== '..' && part.toLowerCase() !== '.git');
  const page = review?.page;
  if (!page || !count(page.number) || page.number < 1 || typeof page.has_more !== 'boolean' ||
      (page.has_more && !count(page.number + 1)) || !validNativeTicket(review.review_ticket)) return false;
  if (!Array.isArray(review.files) || review.files.length > 200 || review.totals?.truncated !== true ||
      review.files.length !== review.totals.files || !count(review.totals.additions) || !count(review.totals.deletions)) return false;
  if (typeof review.session_id !== 'string' || !review.session_id || typeof review.ignore_whitespace !== 'boolean' ||
      !review.source || !['session', 'uncommitted', 'branch', 'committed'].includes(review.source) ||
      (reviewUsesBase(review.source) ? typeof review.base !== 'string' || !review.base.trim() : review.base != null) ||
      (review.is_git !== undefined && typeof review.is_git !== 'boolean') ||
      (review.label != null && typeof review.label !== 'string') ||
      (review.current_branch != null && typeof review.current_branch !== 'string') ||
      (review.bases !== undefined && (!Array.isArray(review.bases) || review.bases.some(s => typeof s !== 'string'))) ||
      (review.source === 'session' ? review.ignore_whitespace : review.is_git !== true || review.baseline !== null) ||
      (review.source === 'committed' && !committedReview(review, null, review.ignore_whitespace))) return false;
  const snapshot = review.baseline;
  if (snapshot !== null && (!snapshot || typeof snapshot.snapshot_id !== 'string' || !snapshot.snapshot_id ||
      !count(snapshot.created_at) || !count(snapshot.snapshots))) return false;
  const seen = new Set<string>();
  let added = 0, removed = 0;
  for (const file of review.files) {
    if (!path(file?.path) || seen.has(file.path) || (file.old_path != null && !path(file.old_path)) ||
        !['added', 'modified', 'deleted', 'renamed'].includes(file.status) ||
        !count(file.additions) || !count(file.deletions) || typeof file.diff !== 'string' ||
        typeof file.binary !== 'boolean' || (file.binary && !!file.diff) || typeof file.truncated !== 'boolean') return false;
    seen.add(file.path);
    added += file.additions;
    removed += file.deletions;
  }
  const exact = review.line_ending_patches;
  if (exact !== undefined && (review.source !== 'session' || !exact || typeof exact !== 'object' ||
      Array.isArray(exact) || Object.entries(exact).some(([name, patch]) => !seen.has(name) ||
        typeof patch !== 'string' || (patch && (!patch.startsWith('diff --git ') || !patch.endsWith('\n')))))) return false;
  return added === review.totals.additions && removed === review.totals.deletions;
}

/** A native receipt, never a path or offset, identifies the current page. */
export async function reviewPage(current: SessionReview, direction: 'previous' | 'next'): Promise<SessionReview> {
  if (!isTauri() || !validReviewPage(current) ||
      (direction === 'next' ? !current.page.has_more : direction !== 'previous' || current.page.number === 1)) {
    throw new Error(reviewChanged);
  }
  const next = await invoke<SessionReview>('review_page', { reviewTicket: current.review_ticket, direction });
  if (!isTauri() || !validReviewPage(next) || next.review_ticket === current.review_ticket ||
      next.page.number !== current.page.number + (direction === 'next' ? 1 : -1) ||
      next.session_id !== current.session_id || next.source !== current.source ||
      next.ignore_whitespace !== current.ignore_whitespace || next.is_git !== current.is_git ||
      next.base !== current.base || next.current_branch !== current.current_branch ||
      next.baseline?.snapshot_id !== current.baseline?.snapshot_id ||
      next.baseline?.created_at !== current.baseline?.created_at ||
      next.baseline?.snapshots !== current.baseline?.snapshots) throw new Error(reviewChanged);
  return next;
}


/** An explicit, read-only view without an export or context ticket. */
export async function reviewUntrackedFolder(
  expectedWorkspace: string, sessionId: string | null, folder: string,
): Promise<SessionReview> {
  if (!isTauri() || !expectedWorkspace || !untrackedPath(folder)) throw new Error(unavailableUntracked);
  const result = await invoke<SessionReview>('review_untracked_folder', { expectedWorkspace, sessionId, folder });
  if (!exactUntracked(result, sessionId, folder)) throw new Error(unavailableUntracked);
  return result;
}

export function validNativeTicket(ticket: unknown): ticket is string {
  return typeof ticket === 'string' &&
    /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(ticket);
}

/** One display-only context response. It cannot be submitted for export. */
export function readReviewContext(reviewTicket: string, path: string): Promise<string | null> {
  return readContext('read_review_context', reviewTicket, path);
}

/** The approved revision and path are resolved by the host. Never retry
 * with a working file if the reviewed commit has moved or is unavailable. */
export async function readCommittedReviewContext(reviewTicket: string, path: string): Promise<string | null> {
  if (!isTauri() || !untrackedPath(path, false)) throw new Error(reviewChanged);
  return readContext('read_committed_review_context', reviewTicket, path);
}

async function readContext(
  command: 'read_review_context' | 'read_committed_review_context',
  reviewTicket: string, path: string,
): Promise<string | null> {
  if (!validNativeTicket(reviewTicket) || !path || path.length > 4096) throw new Error(reviewChanged);
  const result = await invoke<{ review_ticket: string; path: string; diff: string | null }>(
    command, { reviewTicket, path },
  );
  if (result?.review_ticket !== reviewTicket || result.path !== path) throw new Error(reviewChanged);
  if (result.diff === null) return null;
  if (typeof result.diff !== 'string' || result.diff.length > 65536 ||
      !result.diff.startsWith('diff --git a/' + path + ' b/' + path + '\n') ||
      !result.diff.includes('\n@@ -') || !result.diff.endsWith('\n') ||
      new TextEncoder().encode(result.diff).byteLength > 65536) throw new Error(reviewChanged);
  // Four Git headers, one unified hunk, bounded rows, at most two
  // no-newline markers and the trailing split token.
  const lines = result.diff.split('\n');
  if (lines.length > 4096 + 8 || lines.some((line) =>
      line.includes('\0') || (line.length > 2000 && Array.from(line).length > 2000))) {
    throw new Error(reviewChanged);
  }
  return result.diff;
}

/** One current raster from an already displayed, native uncommitted review.
 * The host rechecks policy, owner, review and file identity. No viewer fallback. */
export async function readReviewImage(reviewTicket: string, path: string): Promise<WorkspaceMedia> {
  if (!isTauri() || !validNativeTicket(reviewTicket) || !untrackedPath(path, false) ||
      !/\.(?:png|jpe?g|gif|webp)$/i.test(path)) throw new Error(reviewChanged);
  const reply = await invoke<{ review_ticket: string; media: WorkspaceMedia }>(
    'read_review_image', { reviewTicket, path },
  );
  if (reply?.review_ticket !== reviewTicket || reply.media?.path !== path) throw new Error(reviewChanged);
  return reply.media;
}

/** The host binds this explicit choice to the displayed bytes before showing Save. */
export async function prepareReviewExport(
  reviewTicket: string | undefined,
  scope: { kind: 'all' } | { kind: 'file'; path: string },
): Promise<string> {
  if (!validNativeTicket(reviewTicket)) throw new Error(reviewChanged);
  const saveTicket = await invoke<string>('prepare_review_export', { reviewTicket, scope });
  if (!validNativeTicket(saveTicket)) throw new Error(reviewChanged);
  return saveTicket;
}

/** The destination is the only choice remaining. A null path discards the approval. */
export async function exportReviewedPatch(saveTicket: string, path: string | null): Promise<ReviewPatchExport | null> {
  if (!validNativeTicket(saveTicket)) throw new Error(reviewChanged);
  const result = await invoke<ReviewPatchExport | null>('export_reviewed_patch', { saveTicket, path });
  if (path !== null && !result) throw new Error(reviewChanged);
  return result;
}

/**
 * T92: native save dialog for a review patch export (`dialog:allow-save`),
 * filtered to `.patch`. Resolves to the chosen absolute path, or `null` when
 * the user cancels or outside Tauri (plain browser preview). Dialog failures
 * reject so the caller can toast them.
 */
export async function pickReviewPatchPath(defaultPath: string): Promise<string | null> {
  if (!isTauri()) {
    return null;
  }
  const { save } = await import('@tauri-apps/plugin-dialog');
  const selected = await save({
    title: 'Export review patch',
    defaultPath,
    filters: [{ name: 'Patch', extensions: ['patch'] }],
  });
  return typeof selected === 'string' && selected.trim().length > 0 ? selected : null;
}

/**
 * T92: re-read the selected review source on the host, assemble the unified
 * patch (all files, or only `file`) and atomically write it to the chosen
 * `.patch` path. `source`/`base`/`sessionId` are validated exactly like
 * `review_changes`; `file` must match one reviewed path (the host never writes
 * arbitrary caller-supplied content). Resolves with the final path + counters.
 *
 * T102: `ignoreWhitespace` re-reads the review with the same
 * `git diff --ignore-all-space` filter as the loaded panel, so the exported
 * patch matches the visible filtered diff (false for Session).
 */
export function exportReviewPatch(
  path: string,
  options: {
    source?: ReviewSource;
    base?: string | null;
    sessionId?: string | null;
    file?: string | null;
    ignoreWhitespace?: boolean;
  } = {},
): Promise<ReviewPatchExport> {
  return invoke<ReviewPatchExport>('export_review_patch', {
    path,
    source: options.source ?? 'session',
    base: options.base ?? null,
    sessionId: options.sessionId ?? null,
    file: options.file ?? null,
    ignoreWhitespace: options.ignoreWhitespace ?? false,
  });
}

/** Subscribe to every runtime `AgentEvent`; resolves to an unlisten function. */
export function listenAgentEvents(handler: (event: AgentEvent) => void): Promise<UnlistenFn> {
  return listen<AgentEvent>(AGENT_EVENT_NAME, (event) => handler(event.payload));
}

/**
 * T43: subscribe to both question lifecycle events (`question-asked` and
 * `question-resolved`). Resolves to one unlisten function for both listeners.
 * The host emits them with `emit_to(webview("main"))`; this `listen` registers
 * an `Any` target, which receives them (the browser child page has no
 * capability and never gets app events).
 */
export async function listenQuestionEvents(
  onAsked: (pending: PendingQuestion) => void,
  onResolved: (resolved: QuestionResolvedEvent) => void,
): Promise<UnlistenFn> {
  const unlistenAsked = await listen<PendingQuestion>(QUESTION_ASKED_EVENT_NAME, (event) =>
    onAsked(event.payload),
  );
  try {
    const unlistenResolved = await listen<QuestionResolvedEvent>(
      QUESTION_RESOLVED_EVENT_NAME,
      (event) => onResolved(event.payload),
    );
    return () => {
      unlistenAsked();
      unlistenResolved();
    };
  } catch (error) {
    unlistenAsked();
    throw error;
  }
}

/**
 * T111: subscribe to both secret-request lifecycle events (`secret-requested`
 * and `secret-resolved`). Resolves to one unlisten function for both listeners.
 * The host emits them only to the `main` webview (same rule as questions).
 */
export async function listenSecretRequestEvents(
  onRequested: (pending: PendingSecretRequest) => void,
  onResolved: (resolved: SecretRequestResolvedEvent) => void,
): Promise<UnlistenFn> {
  const unlistenRequested = await listen<PendingSecretRequest>(
    SECRET_REQUESTED_EVENT_NAME,
    (event) => onRequested(event.payload),
  );
  try {
    const unlistenResolved = await listen<SecretRequestResolvedEvent>(
      SECRET_RESOLVED_EVENT_NAME,
      (event) => onResolved(event.payload),
    );
    return () => {
      unlistenRequested();
      unlistenResolved();
    };
  } catch (error) {
    unlistenRequested();
    throw error;
  }
}

// ---------------------------------------------------------------------------
// Desktop update commands (T3.3 native updater; raw updater/process plugin
// permissions stay out of the capability — only these host commands are used).
// ---------------------------------------------------------------------------

/**
 * Ask the native updater for the latest signed GitHub Releases entry.
 * Resolves with a feed status (including `available: false` + `notes` for an
 * unavailable feed); may reject with a string on unexpected host failure.
 */
export function checkUpdateFeed(): Promise<UpdateFeedStatus> {
  return invoke<unknown>('check_update_feed').then(normalizeUpdateFeed);
}

/**
 * Download, signature-verify and install the pending signed update, then
 * restart the app. Resolves only when the install/restart hand-off begins;
 * rejects with a string on failure. The host cancels active work (including a
 * running turn) before restarting.
 */
export function installNativeUpdate(expectedVersion: string): Promise<void> {
  return invoke<void>('install_native_update', { expectedVersion });
}

/**
 * Subscribe to `desktop-update-progress` while `installNativeUpdate` runs.
 * Payloads are normalised defensively because they cross the IPC boundary;
 * malformed events are dropped rather than rendered. Resolves to an unlisten
 * function.
 */
export function listenUpdateProgress(
  handler: (progress: UpdateProgress) => void,
): Promise<UnlistenFn> {
  return listen<unknown>(UPDATE_PROGRESS_EVENT_NAME, (event) => {
    const progress = normalizeUpdateProgress(event.payload);
    if (progress) {
      handler(progress);
    }
  });
}

/**
 * Current installed app version via Tauri's `app` plugin. `getVersion()` is
 * covered by the existing `core:default` capability (`core:app:default`), so no
 * extra permission is required. Rejects in a plain browser preview; callers
 * degrade to an unknown-version label.
 */
export async function getAppVersion(): Promise<string> {
  const version = await getVersion();
  return typeof version === 'string' ? version.trim() : '';
}

// ---------------------------------------------------------------------------
// T14 — in-process remote control server (desktop Settings → Server only)
// ---------------------------------------------------------------------------

export interface RemoteMdnsStatus {
  active: boolean;
  hostname: string;
  url: string | null;
  warning: string | null;
}

export interface RemoteTailscaleStatus {
  available: boolean;
  connected: boolean;
  machineName: string | null;
  tailnetUrl: string | null;
  tailscaleIp: string | null;
  serveEnabled: boolean;
  canChangeServe: boolean;
  error: string | null;
  guidance: string | null;
  checked: boolean;
}

export interface RemoteUrls {
  mdns: string | null;
  lan: string | null;
  loopback: string;
  tailscale: string | null;
  directTailscale: string | null;
  preferredPairingUrl: string | null;
}

/** LAN reachability self-check result (T26). `reachable` proves the desktop
 * could fetch its own `/api/health` through the LAN IPv4; `unreachable` usually
 * means a firewall; `unavailable` means no LAN IPv4 was detected. */
export type RemoteLanState = 'reachable' | 'unreachable' | 'unavailable';

export interface RemoteLanStatus {
  state: RemoteLanState;
  url: string | null;
}

/** Desktop-only view of the remote server. The pairing code / QR are shown
 * only here (Tauri IPC), never over the remote HTTP API. */
export interface RemoteStatus {
  running: boolean;
  port: number;
  pairingCode: string | null;
  qrSvg: string | null;
  urls: RemoteUrls;
  lan: RemoteLanStatus;
  mdns: RemoteMdnsStatus;
  tailscale: RemoteTailscaleStatus;
  pairedClients: number;
  screenRevision: string | null;
  keepScreenActive: boolean;
  lastError: string | null;
}

export const DEFAULT_REMOTE_PORT = 38421;

export function getRemoteStatus(): Promise<RemoteStatus> {
  return invoke<RemoteStatus>('remote_status');
}

export function startRemote(port?: number | null): Promise<RemoteStatus> {
  return invoke<RemoteStatus>('remote_start', { port: port ?? null });
}

export function setRemoteScreenActive(revision: string, enable: boolean): Promise<RemoteStatus> {
  return invoke<RemoteStatus>('remote_set_screen_active', { revision, enable });
}

export function stopRemote(): Promise<RemoteStatus> {
  return invoke<RemoteStatus>('remote_stop');
}

export function regenerateRemotePin(): Promise<RemoteStatus> {
  return invoke<RemoteStatus>('remote_regenerate_pin');
}

export function enableRemoteTailscale(): Promise<RemoteStatus> {
  return invoke<RemoteStatus>('remote_tailscale_enable');
}

export function disableRemoteTailscale(): Promise<RemoteStatus> {
  return invoke<RemoteStatus>('remote_tailscale_disable');
}

export function refreshRemoteTailscale(): Promise<RemoteStatus> {
  return invoke<RemoteStatus>('remote_tailscale_refresh');
}


// ---------------------------------------------------------------------------
// T17 — Quick Open workspace file search + read-only file viewer
// ---------------------------------------------------------------------------

export interface WorkspaceFileMatch {
  /** Workspace-relative path with `/` separators. */
  path: string;
  /** Final path component. */
  name: string;
  /** Parent directory (`''` for root-level files). */
  dir: string;
}

export type OfficeBlock =
  | { kind: 'heading' | 'text' | 'bullet'; text: string; level: number }
  | { kind: 'table'; rows: string[][] };

export interface OfficePreview {
  kind: 'document' | 'spreadsheet' | 'presentation';
  sections: { name: string; blocks: OfficeBlock[] }[];
  truncated: boolean;
}

export interface WorkspaceFileContent {
  path: string;
  name: string;
  dir: string;
  extension: string | null;
  /** Friendly language hint (Rust, TypeScript, Markdown, …) or null. */
  language: string | null;
  /** Full on-disk size in bytes (even when content is truncated). */
  size: number;
  /**
   * T83: file modification time in Unix epoch milliseconds (0 when the host
   * could not read it). The FileViewer uses it (with `size`) as the baseline
   * for its live-refresh stat poll.
   */
  mtime_ms: number;
  /** True when content was capped at 512 KiB. */
  truncated: boolean;
  /** True for NUL/invalid-UTF-8 data; `content` is empty in that case. */
  binary: boolean;
  content: string;
  /** Bounded display-only extraction from a supported Office package. */
  office?: OfficePreview;
  /** Present only for an eligible normal viewer read. Never persist or reuse on another snapshot. */
  outline_ticket?: string;
  /** Native, main-viewer only. Expires on reload or change of chat or file. */
  copy_ticket?: string;
}

export interface FileSymbol {
  name: string;
  kind: string;
  depth: number;
  line: number;
  column: number;
  end_line: number;
}

export interface FileSymbols {
  symbols: FileSymbol[];
  truncated: boolean;
}

export function workspaceFileSymbols(
  ticket: string, path: string, expectedWorkspace: string, request: FileSearchRequest,
): Promise<FileSymbols> {
  return invoke<FileSymbols>('workspace_file_symbols', { ticket, path, expectedWorkspace, request });
}

export interface DefinitionLocation {
  id: string;
  path: string;
  line: number;
  column: number;
}

export interface FileDefinitions {
  locations: DefinitionLocation[];
  truncated: boolean;
}

export interface OpenedDefinition {
  file: WorkspaceFileContent;
  line: number;
  column: number;
}

export function workspaceFileDefinitions(
  ticket: string, path: string, expectedWorkspace: string, line: number, column: number, request: FileSearchRequest,
): Promise<FileDefinitions> {
  return invoke<FileDefinitions>('workspace_file_definitions', { ticket, path, expectedWorkspace, line, column, request });
}

/** A one-based source line and UTF-16 column in the exact displayed file. */
export interface FileLocationQuery {
  kind: 'implementation' | 'references';
  line: number;
  column: number;
}

export function workspaceFileLocations(
  ticket: string, path: string, expectedWorkspace: string, query: FileLocationQuery, request: FileSearchRequest,
): Promise<FileDefinitions> {
  return invoke<FileDefinitions>('workspace_file_locations', { ticket, path, expectedWorkspace, query, request });
}

/** The path is always the original source. The host resolves the destination
 * from a single-use result ID and revalidates both documents. */
export function openWorkspaceDefinition(
  ticket: string, path: string, expectedWorkspace: string, id: string, request: FileSearchRequest,
): Promise<OpenedDefinition> {
  return invoke<OpenedDefinition>('open_workspace_definition', { ticket, path, expectedWorkspace, id, request });
}

export function cancelWorkspaceFileSymbols(request: FileSearchRequest): Promise<void> {
  return invoke<void>('cancel_workspace_file_symbols', { request });
}

/** Quick Open (⌘P): bounded, .gitignore-aware workspace file search. */
export function searchWorkspaceFiles(
  query: string,
  limit = 50,
  scope?: { expectedWorkspace: string; request: FileSearchRequest },
): Promise<WorkspaceFileMatch[]> {
  return invoke<WorkspaceFileMatch[]>('search_workspace_files', {
    query, limit, ...(scope ? { expectedWorkspace: scope.expectedWorkspace, request: scope.request } : {}),
  });
}

/** File searches have the same wire shape as session searches, with independent native cancellation. */
export type FileSearchRequest = SessionSearchRequest;

export function cancelWorkspaceFileSearch(request: FileSearchRequest): Promise<void> {
  return invoke<void>('cancel_workspace_file_search', { request });
}

/** Read a workspace-relative file for the read-only viewer (path-guarded). */
export function readWorkspaceFile(path: string, terminal?: TerminalFileLink): Promise<WorkspaceFileContent> {
  return invoke<WorkspaceFileContent>('read_workspace_file', terminal ? { path, terminal } : { path });
}

/** A normal viewer can open binary and Office previews, independently of diagnostics. */
export function readViewerSnapshot(path: string, viewerWorkspace: string): Promise<WorkspaceFileContent> {
  if (!viewerWorkspace) return Promise.reject(new Error('The project is unavailable.'));
  return invoke<WorkspaceFileContent>('read_workspace_file', { path, viewerWorkspace });
}

/** Native Save As. The UI never supplies a destination or any file bytes. */
export async function saveWorkspaceCopy(ticket: string): Promise<boolean> {
  if (!validNativeTicket(ticket)) throw new Error('Reopen the file to save a copy.');
  const saved = await invoke<unknown>('save_workspace_copy', { ticket });
  if (typeof saved !== 'boolean') throw new Error('Could not confirm the file copy.');
  return saved;
}

export interface ChatImageOwner {
  expectedWorkspace: string;
  sessionId: string;
  /** Persisted user message or the assistant message that issued the call. */
  messageId: string;
  callId: string | null;
}

export function validChatImageId(value: unknown): value is string {
  return typeof value === 'string' && value !== '00000000-0000-0000-0000-000000000000' &&
    /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/.test(value);
}

export function validChatImageOwner({ expectedWorkspace, sessionId, messageId, callId }: ChatImageOwner) {
  return typeof expectedWorkspace === 'string' && !!expectedWorkspace.trim() && !expectedWorkspace.includes('\0') &&
    validChatImageId(sessionId) && validChatImageId(messageId) &&
    (callId === null || (typeof callId === 'string' && !!callId.trim() && callId.length <= 512 &&
      !/[\u0000-\u001f\u007f-\u009f\ud800-\udfff]/u.test(callId) && new TextEncoder().encode(callId).length <= 512));
}

/** A proof of the displayed image, never an output path, filename or payload. */
export async function saveChatImage(owner: ChatImageOwner, sha256: string): Promise<boolean> {
  if (!validChatImageOwner(owner) || typeof sha256 !== 'string' || !/^[0-9a-f]{64}$/.test(sha256)) {
    throw new Error('Reopen the image to save a copy.');
  }
  const { expectedWorkspace, sessionId, messageId, callId } = owner;
  const saved = await invoke<unknown>('save_chat_image', { expectedWorkspace, sessionId, messageId, callId, sha256 });
  if (typeof saved !== 'boolean') throw new Error('Could not confirm the image save.');
  return saved;
}

/** A source location must still belong to the project that reported it. */
export function readDiagnosticFile(path: string, expectedWorkspace: string): Promise<WorkspaceFileContent> {
  if (!expectedWorkspace) return Promise.reject(new Error('The project is unavailable.'));
  return invoke<WorkspaceFileContent>('read_workspace_file', { path, expectedWorkspace });
}

/** Relative diagnostics default to the host's verified launch directory.
 * A shell's OSC 7 report is untrusted until the native file guard accepts it. */
export interface TerminalFileLink {
  id: string;
  workspace: string;
  directoryHint?: string;
}

/**
 * T59/T83 preview media payload from `read_workspace_media`: an allowlisted
 * image (PNG/JPEG/GIF/WebP/BMP/SVG), audio (MP3/WAV/M4A/OGG/FLAC), video
 * (MP4/M4V/WebM/MOV) or PDF file as standard padded base64 (no `data:` prefix).
 * `bytes` is the decoded byte count and `mtime_ms` the file modification time
 * in Unix epoch milliseconds. Per-category caps (images 8 MiB, audio 24 MiB,
 * video/PDF 32 MiB) reject over-cap files, never truncate them. The command
 * shares `read_workspace_file`'s path guard.
 */
export interface WorkspaceMedia {
  path: string;
  name: string;
  /**
   * One of image/png, image/jpeg, image/gif, image/webp, image/bmp,
   * image/svg+xml, audio/mpeg, audio/wav, audio/mp4, audio/ogg, audio/flac,
   * video/mp4, video/webm, video/quicktime or application/pdf.
   */
  mime: string;
  bytes: number;
  /** File modification time in Unix epoch milliseconds (0 when unavailable). */
  mtime_ms: number;
  base64: string;
}

/**
 * T59/T83: read an allowlisted workspace-relative image/audio/video/PDF for
 * the FileViewer's Preview mode (per-category caps; path-guarded; content
 * sniffed against the extension).
 */
export function readWorkspaceMedia(path: string, expectedWorkspace?: string): Promise<WorkspaceMedia> {
  return invoke<WorkspaceMedia>('read_workspace_media', expectedWorkspace === undefined ? { path } : { path, expectedWorkspace });
}

/**
 * T83 live-refresh stat payload from `workspace_file_stat`: a tiny path-guarded
 * probe of the open file. `exists` is false for a missing/non-regular path
 * inside the workspace (size/mtime then 0); outside/traversal/symlink-escape
 * paths are clean errors. Never contains file bytes.
 */
export interface WorkspaceFileStat {
  path: string;
  exists: boolean;
  size: number;
  mtime_ms: number;
}

/**
 * T83: lightweight stat probe polled by the open FileViewer (~1.8 s while
 * focused) to detect file changes without re-reading content. Local-only.
 */
export function workspaceFileStat(path: string, expectedWorkspace?: string): Promise<WorkspaceFileStat> {
  return invoke<WorkspaceFileStat>('workspace_file_stat', expectedWorkspace === undefined ? { path } : { path, expectedWorkspace });
}

/** The normal poll also returns exists=false for inaccessible entries. Only
 * the strict scoped check can offer a search after an exact preview fails. */
export async function missingFileReference(path: string, expectedWorkspace: string): Promise<boolean> {
  if (!path || !expectedWorkspace) return false;
  try {
    const stat = await invoke<WorkspaceFileStat>('workspace_file_stat', { path, expectedWorkspace, missingReference: true });
    return stat?.path === path && stat.exists === false && stat.size === 0 && stat.mtime_ms === 0;
  } catch {
    return false;
  }
}

// ---------------------------------------------------------------------------
// T105 — real workspace filesystem watcher (`workspace-files-changed`)
// ---------------------------------------------------------------------------

/**
 * T105: Tauri event emitted (main webview only) with one debounced,
 * coalesced batch of workspace filesystem changes. The host watches the
 * **active/displayed** workspace recursively with `notify`, ignores noisy dirs
 * (`.git`, `node_modules`, `target`, `dist`, `build`, `.next`, `.turbo`,
 * `.cache`, `vendor`, `.truongcode`, `__pycache__`, `.venv`) and OS noise
 * files, and only ever includes workspace-relative paths.
 */
export const WORKSPACE_FILES_CHANGED_EVENT_NAME = 'workspace-files-changed';

/** Coarse workspace change kind. `renamed` may be unpaired (macOS FSEvents). */
export type WorkspaceChangeKind = 'created' | 'changed' | 'removed' | 'renamed' | 'any';

/** One changed path in a `workspace-files-changed` batch. */
export interface WorkspaceFileChange {
  /** Workspace-relative `/`-separated path (or `.` for a rescan wildcard). */
  path: string;
  kind: WorkspaceChangeKind;
  /** Previous workspace-relative path for a paired rename (inotify/Windows). */
  from?: string | null;
}

/**
 * T105 `workspace-files-changed` payload. `count` is the number of distinct
 * paths tracked in the batch; `paths` holds at most 200 sorted entries;
 * `truncated` is true when the batch was capped (the UI then refreshes every
 * visible surface / probes the open file instead of relying on a path match);
 * `seq` is a per-watcher strictly increasing batch number starting at 1.
 */
export interface WorkspaceFilesChangedEvent {
  /** Normalized canonical workspace root — matches `workspacePath`. */
  workspace: string;
  paths: WorkspaceFileChange[];
  count: number;
  truncated: boolean;
  seq: number;
}

/**
 * T105: subscribe to `workspace-files-changed` (main webview only). Returns
 * the unlisten function. Payload is validated again in `lib/workspaceWatch.ts`.
 */
export function listenWorkspaceFilesChanged(
  handler: (event: WorkspaceFilesChangedEvent) => void,
): Promise<UnlistenFn> {
  return listen<WorkspaceFilesChangedEvent>(WORKSPACE_FILES_CHANGED_EVENT_NAME, (event) =>
    handler(event.payload),
  );
}

/**
 * T105: `workspace_watch_status` QA/debug payload (active watcher state,
 * canonical root, last non-fatal start error, ignore list and debounce/cap
 * limits). No content or secrets. Local-only.
 */
export interface WorkspaceWatchStatus {
  active: boolean;
  workspace: string | null;
  error: string | null;
  ignored_dirs: string[];
  debounce_ms: number;
  max_batch_ms: number;
  max_paths: number;
}

/** T105: active workspace-watcher state (QA/debug; mirrors `workspace_watch_status`). */
export function workspaceWatchStatus(): Promise<WorkspaceWatchStatus> {
  return invoke<WorkspaceWatchStatus>('workspace_watch_status');
}

// ---------------------------------------------------------------------------
// T32 — Open-in + workspace Files tree
// ---------------------------------------------------------------------------

/** Bounded workspace file listing for the Files tree (`list_workspace_tree`). */
export interface WorkspaceTreeListing {
  /** Sorted workspace-relative files (`/` separators). */
  files: WorkspaceFileMatch[];
  /** Effective cap that was applied (1..=2000). */
  limit: number;
  /** True when the cap/walk was hit, so the tree may omit files. */
  truncated: boolean;
  /** Opaque owner of this listing. A plain listing never invokes Git. */
  git_ticket?: string;
  /** Shared metadata must be disclosed before opting in on this ticket. */
  git_scope?: 'managed' | 'refresh';
  /** Literal indices in this response, paired with porcelain v1 status codes. */
  git_status?: { changes: Array<[number, string]>; partial: boolean };
}

/** A direct name page is metadata, never a file read or a Git review. */
export interface WorkspaceDirectoryQuery {
  folder: string;
  after: string | null;
  focus: string | null;
}

export interface WorkspaceDirectoryPage {
  folder: string;
  entries: Array<{ name: string; directory: boolean }>;
  next: string | null;
  selected: string | null;
}

export function listWorkspaceDirectory(
  expectedWorkspace: string, listingTicket: string, directory: WorkspaceDirectoryQuery, request: FileSearchRequest,
): Promise<WorkspaceDirectoryPage> {
  return invoke<WorkspaceDirectoryPage>('list_workspace_directory', { expectedWorkspace, listingTicket, directory, request });
}

/** A changed file from a current opt-in Files listing. */
export interface FilesReviewTarget {
  expectedWorkspace: string;
  statusTicket: string;
  path: string;
}

/** One editor the host can open workspace files/folders in. */
export interface OpenInEditor {
  /** Fixed editor id, or a terminal id when explicitly requested. */
  id: string;
  /** Human label (`System default`, `VS Code`, `Cursor`, …). */
  label: string;
  /** True when this editor can be launched on the current machine. */
  available: boolean;
}

/** Files tree: bounded (≤2000), sorted, `.gitignore`-aware workspace listing. */
export function listWorkspaceTree(
  limit = 2000, expectedWorkspace?: string, statusTicket?: string,
): Promise<WorkspaceTreeListing> {
  return invoke<WorkspaceTreeListing>('list_workspace_tree', { limit, expectedWorkspace, statusTicket });
}

/** Installed open-in editors (system default first, then VS Code/Cursor/Zed/Sublime). */
export function listOpenInEditors(includeTerminals = false): Promise<OpenInEditor[]> {
  return includeTerminals
    ? invoke<OpenInEditor[]>('open_in_editors', { includeTerminals })
    : invoke<OpenInEditor[]>('open_in_editors');
}

/** The host opens a directory only. A file contributes its parent. */
export function openInTerminal(
  path: string | null,
  terminal: string,
  expectedWorkspace: string,
): Promise<void> {
  return invoke<void>('open_in_terminal', { path, terminal, expectedWorkspace });
}

/** A file manager might open a folder without supporting item selection.
 * Existing hosts resolve a successful launch with no result. */
export type FileLaunchNotice = 'selection_unconfirmed' | null | void;

/**
 * Reveal a workspace-relative file/folder (or the workspace root when `path`
 * is null) in Finder / File Explorer / the Linux file manager. Path-guarded
 * and argv-only in Rust; never accepts an absolute path from here.
 */
export function revealInFileManager(path: string | null, expectedWorkspace: string): Promise<FileLaunchNotice> {
  return invoke<FileLaunchNotice>('reveal_in_file_manager', { path, expectedWorkspace });
}

/**
 * Open a workspace-relative file/folder (or the workspace root) in an
 * allowlisted editor, or the system default handler when `editor` is null.
 * The host re-validates the path and editor id; argv only.
 */
export function openInEditor(
  path: string | null,
  editor: string | null,
  expectedWorkspace: string,
): Promise<FileLaunchNotice> {
  return invoke<FileLaunchNotice>('open_in_editor', { path, editor, expectedWorkspace });
}

/** The project path is resolved by the host from a live main preview. */
export async function openFileInProject(
  ticket: string, path: string, editor: 'vscode' | 'cursor' | 'zed', expectedWorkspace: string,
): Promise<void> {
  if (!validNativeTicket(ticket) || !path || !expectedWorkspace || !['vscode', 'cursor', 'zed'].includes(editor)) {
    throw new Error('Reopen this file and choose an available editor.');
  }
  await invoke<void>('open_file_in_project', { request: { ticket, path, editor, expectedWorkspace } });
}

// ---------------------------------------------------------------------------
// T28 — real terminal panel (PTY + xterm)
// ---------------------------------------------------------------------------

/** Tauri event carrying raw base64-encoded PTY bytes for a terminal. */
export const TERMINAL_OUTPUT_EVENT_NAME = 'tc://terminal-output';
/** Tauri event carrying a terminal shell's exit status. */
export const TERMINAL_EXIT_EVENT_NAME = 'tc://terminal-exit';

/** One live terminal returned by `terminal_open` / `terminal_list`. */
export interface TerminalInfo {
  id: string;
  /** Tab label (`Terminal 1`, `Terminal 2`, …). */
  title: string;
  /** Canonical working directory the shell was started in. */
  cwd: string;
  /** Shell display name (`zsh`, `bash`, `pwsh`, …). */
  shell: string;
}

/** Payload of `tc://terminal-output` (raw PTY bytes, base64). */
export interface TerminalOutputEvent {
  id: string;
  data_base64: string;
}

/** Payload of `tc://terminal-exit` (`code` is null when signalled). */
export interface TerminalExitEvent {
  id: string;
  code: number | null;
  signal: string | null;
}

/**
 * T96: one selectable terminal shell returned by `list_terminal_shells`.
 *
 * `id` is a curated allowlist value (`default`, `zsh`, `bash`, `sh`, and
 * `pwsh`/`powershell`/`cmd`/`gitbash`/`wsl` on Windows); the host never returns arbitrary
 * shells. `available` is true when the id resolves to an executable; `path`
 * is the sanitized resolved executable path (hidden for unavailable rows).
 */
export interface TerminalShellInfo {
  id: string;
  /** Display-safe label (`Default ($SHELL: /bin/zsh)`, `zsh`, …). */
  label: string;
  available: boolean;
  path: string | null;
}

/**
 * T96: list the curated terminal shells with resolved availability. The host
 * resolves names on `PATH` and validates `$SHELL`; labels/paths are sanitized.
 */
export function listTerminalShells(): Promise<TerminalShellInfo[]> {
  return invoke<TerminalShellInfo[]>('list_terminal_shells');
}

/** Only the host resolves the saved directory. Never pass a path or label. */
export interface TerminalChat {
  sessionId: string;
  createdAt: number;
  parentId: string | null;
}

/**
 * Open a new PTY-backed shell in the displayed chat's saved working directory.
 * A null owner means the active blank draft. Sizes are clamped by
 * the host (cols 2–500, rows 1–300); at most 8 sessions may be live.
 *
 * T96: `shell` is an optional curated shell id (`default`/`zsh`/`bash`/`sh`;
 * Windows: `pwsh`/`powershell`/`cmd`/`gitbash`/`wsl`). `null`/omitted keeps the host's
 * `$SHELL` default. Unknown ids are rejected by the host with `invalid shell`
 * before any PTY is created; open terminals are unaffected. When a
 * Windows shell is opted in the host receives its ID and mark switches.
 */
export function openTerminal(
  cols: number,
  rows: number,
  cwd: TerminalChat | null,
  shell: string | null | import('./lib/terminalSettings').TerminalLaunchChoice,
  expectedWorkspace: string,
  deferOutput = false,
): Promise<TerminalInfo> {
  return invoke<TerminalInfo>('terminal_open', {
    cwd, cols, rows, shell, expectedWorkspace, ...(deferOutput ? { deferOutput } : {}),
  });
}

/** Release a deferred shell only after both listeners can route its id. */
export function attachTerminal(id: string, expectedWorkspace: string, cwd?: TerminalChat): Promise<void> {
  return invoke<void>('terminal_attach', { id, expectedWorkspace, ...(cwd ? { cwd } : {}) });
}

/** Verify attached shells before restoring this project's in-memory panes. */
export function resumeTerminals(ids: string[], expectedWorkspace: string): Promise<string[]> {
  return invoke<string[]>('terminal_resume', { ids, expectedWorkspace });
}

/** Send raw input (keystrokes, paste data) to a terminal's PTY. */
export function writeTerminal(id: string, data: string): Promise<void> {
  return invoke<void>('terminal_write', { id, data });
}

/** Resize a terminal's PTY (xterm `fit()` → `terminal_resize`). */
export function resizeTerminal(id: string, cols: number, rows: number): Promise<void> {
  return invoke<void>('terminal_resize', { id, cols, rows });
}

/** Live terminals in creation order. */
export function listTerminals(): Promise<TerminalInfo[]> {
  return invoke<TerminalInfo[]>('terminal_list');
}

/** Close one terminal (idempotent: `false` when it already exited). */
export function closeTerminal(id: string): Promise<boolean> {
  return invoke<boolean>('terminal_close', { id });
}

/** Close exactly the old panel's terminals on a workspace switch. A delayed
 * global close could otherwise kill a shell just opened in the new project. */
export async function closeAllTerminals(ids?: readonly string[]): Promise<number> {
  if (!ids) return invoke<number>('terminal_close_all');
  const closed = await Promise.all(ids.map((id) => closeTerminal(id).catch(() => false)));
  return closed.filter(Boolean).length;
}

/** Subscribe to `tc://terminal-output`; resolves to the unlisten function. */
export function listenTerminalOutput(
  handler: (event: TerminalOutputEvent) => void,
): Promise<UnlistenFn> {
  return listen<TerminalOutputEvent>(TERMINAL_OUTPUT_EVENT_NAME, (event) => handler(event.payload));
}

/** Subscribe to `tc://terminal-exit`; resolves to the unlisten function. */
export function listenTerminalExit(
  handler: (event: TerminalExitEvent) => void,
): Promise<UnlistenFn> {
  return listen<TerminalExitEvent>(TERMINAL_EXIT_EVENT_NAME, (event) => handler(event.payload));
}

// ---------------------------------------------------------------------------
// T38 in-app browser (native child webview + Browser panel)
// ---------------------------------------------------------------------------

/** Tauri event name carrying every `BrowserState` change. */
export const BROWSER_STATE_EVENT = 'browser-state';

/** One open browser tab (T45). Titles/URLs are page-derived, untrusted data. */
export interface BrowserTabInfo {
  /** Stable id `tab_<uuid>`; accepted by browser_tabs_focus/close + optional page-tool `tab_id`. */
  id: string;
  title: string;
  url: string;
  loading: boolean;
  /** True once this tab has a native child webview (a page was opened). */
  page_open: boolean;
  active: boolean;
  /** T53: this tab's page zoom scale (1.0 = 100%, 0.5..=2.0). */
  zoom: number;
}

/** Maximum open browser tabs (mirrors `MAX_BROWSER_TABS` in browser.rs). */
export const MAX_BROWSER_TABS = 8;

export interface BrowserViewportSize {
  width: number;
  height: number;
}

export interface BrowserViewport extends BrowserViewportSize {
  rendered_width: number;
  rendered_height: number;
}

/**
 * Snapshot of the in-app browser owned by the Rust `BrowserManager`.
 *
 * The top-level `page_open/url/title/loading/can_go_back/can_go_forward/error`
 * fields project the **active tab**; `tabs` + `active_tab_id` describe the full
 * tab inventory.
 */
export interface BrowserState {
  /** Present only when the current native tab has a custom viewport. */
  viewport?: BrowserViewport;
  /** Native capture order shared by browser-state events and IPC replies. */
  sequence?: number;
  /** Active tab navigation counter. Changes even for same-URL reloads. */
  navigation?: number | null;
  /** True once the active tab has a native child webview (a page was opened). */
  page_open: boolean;
  url: string;
  title: string;
  loading: boolean;
  can_go_back: boolean;
  can_go_forward: boolean;
  /** Active tab's last blocked navigation / pop-up / download / load error. */
  error: string | null;
  /** T53: active tab's page zoom scale (1.0 = 100%, 0.5..=2.0). */
  zoom: number;
  /** All open tabs in creation order (in-memory only; max 8). */
  tabs: BrowserTabInfo[];
  /** Active tab id; `null` only when no tab exists (fresh manager). */
  active_tab_id: string | null;
}

/** State before the first navigation / with no tabs. */
export const EMPTY_BROWSER_STATE: BrowserState = {
  page_open: false,
  url: '',
  title: '',
  loading: false,
  can_go_back: false,
  can_go_forward: false,
  error: null,
  zoom: 1,
  tabs: [],
  active_tab_id: null,
};

/** Logical-pixel frame + visibility for the native child webview. */
export interface BrowserFrameInput {
  visible: boolean;
  x: number;
  y: number;
  w: number;
  h: number;
}

/** Current browser state (called when the panel mounts). */
export function getBrowserState(): Promise<BrowserState> {
  return invoke<BrowserState>('browser_state');
}

/**
 * Sync the native webview's logical-pixel frame and show/hide it. The
 * frontend owns visibility: `visible: false` whenever an HTML overlay could
 * cover the panel, the panel is closed, or the app left the workbench.
 */
export function setBrowserBounds(frame: BrowserFrameInput): Promise<BrowserState> {
  return invoke<BrowserState>('browser_set_bounds', {
    visible: frame.visible,
    x: frame.x,
    y: frame.y,
    w: frame.w,
    h: frame.h,
  });
}

/** The document and active selection rendered when a control was used.
 * A blank tab can be navigated before its first native webview exists. */
export interface BrowserControl extends BrowserSelectionPage {
  sequence: number;
  page_open: boolean;
  loading: boolean;
}

/** Resize only the reviewed tab. The outer dock frame stays independent. */
export function setBrowserViewport(owner: BrowserControl, viewport: BrowserViewportSize | null): Promise<BrowserState> {
  return invoke<BrowserState>('browser_set_bounds', viewport === null ? { owner, reset: true } :
    { owner, viewport: { width: viewport.width, height: viewport.height } });
}

export interface BrowserPageReference {
  tab_id: string;
  navigation: number;
  origin: string;
}

/** No DOM access or full address is needed for a page reference. */
export function readBrowserPageReference(owner: BrowserControl): Promise<BrowserPageReference> {
  return invoke<BrowserPageReference>('browser_page_reference', { owner });
}

/** Validate + navigate the in-app browser (creates the native view on first call). */
export function navigateBrowser(url: string, owner: BrowserControl): Promise<BrowserState> {
  return invoke<BrowserState>('browser_navigate', { url, owner });
}

export function browserBack(owner: BrowserControl): Promise<BrowserState> {
  return invoke<BrowserState>('browser_back', { owner });
}

export function browserForward(owner: BrowserControl): Promise<BrowserState> {
  return invoke<BrowserState>('browser_forward', { owner });
}

export function browserReload(owner: BrowserControl): Promise<BrowserState> {
  return invoke<BrowserState>('browser_reload', { owner });
}

export function browserStop(owner: BrowserControl): Promise<BrowserState> {
  return invoke<BrowserState>('browser_stop', { owner });
}

/** Give the active tab's native page keyboard focus (user-driven toolbar/URL-bar
 * navigation or tab switch only; agent tools never call this, so they cannot
 * steal composer focus). */
export function focusBrowser(page: BrowserSelectionPage): Promise<void> {
  return invoke<void>('browser_focus', { page });
}

/** Only panel startup requests an initial blank tab. The host may instead
 * return the tab selected by another opener before its state event arrived. */
export function openBrowserTab(url?: string | null, owner?: BrowserControl, startup?: { onlyIfEmpty: true }) {
  return invoke<BrowserState & { initial_tab?: boolean }>('browser_tabs_open', {
    url: url ?? null, owner, ...(startup?.onlyIfEmpty ? { onlyIfEmpty: true } : {}),
  });
}

/** A reviewed terminal URL must never fall through to unrestricted tab IPC. */
export function openTerminalBrowserLink(url: string, id: string, workspace: string, chat: TerminalChat | null) {
  return invoke<void>('browser_open_terminal_link', { url, id, workspace, chat });
}

/** Only the destination and displayed owner are needed, never the source document. */
export function openPreviewBrowserLink(url: string, workspace: string, chat: TerminalChat | null) {
  return invoke<void>('browser_open_preview_link', { url, workspace, chat });
}

/** Switch to an existing browser tab (its hidden webview is shown; page state preserved). */
export function focusBrowserTab(tabId: string, owner: BrowserControl, suggestedAt?: number): Promise<BrowserState> {
  if (suggestedAt === undefined) return invoke<BrowserState>('browser_tabs_focus', { tabId, owner });
  if (!Number.isSafeInteger(suggestedAt) || suggestedAt < 1 || suggestedAt > owner.sequence) {
    return Promise.reject(new Error('That tab changed. Choose it again.'));
  }
  return invoke<BrowserState>('browser_tabs_focus', { tabId, owner, suggestedAt });
}

/** Close a browser tab (destroys its webview). Closing the last tab leaves a
 * fresh blank tab open so the panel stays open. */
export function closeBrowserTab(tabId: string, owner: BrowserControl): Promise<BrowserState> {
  return invoke<BrowserState>('browser_tabs_close', { tabId, owner });
}

/** Destroy every browser tab/webview (leaving the workbench / workspace switch). */
export function closeAllBrowserTabs(): Promise<BrowserState> {
  return invoke<BrowserState>('browser_close_all');
}

// ---------------------------------------------------------------------------
// T53: in-page find, page zoom and selected-page-text quoting
// ---------------------------------------------------------------------------

/** T53: result of an in-page find pass (count + 1-based current index). */
export interface BrowserFindResult {
  count: number;
  limited: boolean;
  /** 1-based index of the highlighted match; 0 when `count === 0`. */
  index: number;
  url: string;
  title: string;
}

/** T53: selection read from the active page (`window.getSelection`). */
export interface BrowserSelection {
  /** Single-use host receipt. Never part of the composed prompt. */
  capture?: string;
  text: string;
  url: string;
  title: string;
}

export type BrowserFindStep = 'new' | 'next' | 'prev';
export type BrowserZoomAction = 'in' | 'out' | 'reset';

export interface BrowserFindRequest {
  page: BrowserSelectionPage;
  sequence: number;
  request: number;
  /** Last confirmed ordinal in this exact search, or 0 for a fresh pass. */
  anchor: number;
}

export function browserFind(
  query: string, step: BrowserFindStep, owner: BrowserFindRequest,
): Promise<BrowserFindResult> {
  return invoke<BrowserFindResult>('browser_find', { query, step, owner });
}

/** Removes only this pass's highlight, preserving ordinary text selections. */
export function clearBrowserFind(owner: BrowserFindRequest): Promise<void> {
  return invoke<void>('browser_find_clear', { owner });
}

/** T53: zoom the active tab's page natively (`in` / `out` / `reset`). */
export function browserZoom(action: BrowserZoomAction, owner: BrowserControl): Promise<BrowserState> {
  return invoke<BrowserState>('browser_zoom', { action, owner });
}

/** T53: read the active page's selected text (+ URL/title) for quoting. */
export interface BrowserSelectionPage {
  tab_id: string;
  navigation: number;
  url: string;
}

export function readBrowserSelection(page?: BrowserSelectionPage): Promise<BrowserSelection> {
  return page ? invoke<BrowserSelection>('browser_selection', { page }) : invoke<BrowserSelection>('browser_selection');
}

/** Legacy replies have no receipt. Do not send a broad clear to that host. */
export function clearBrowserSelection(owner?: BrowserSelectionPage & { capture?: string }): Promise<void> {
  if (!owner?.capture) return Promise.resolve();
  const { capture, ...page } = owner;
  return invoke<void>('browser_clear_selection', { page, capture });
}

/** Open the current page in the system default browser via the backend's
 * validated, shell-free OS launcher. */
export function openBrowserExternal(owner: BrowserControl): Promise<void> {
  return invoke<void>('browser_open_external', { owner });
}

// ---------------------------------------------------------------------------
// T76: bounded, redacted per-tab console & network diagnostics
// ---------------------------------------------------------------------------

/** T76: console levels captured from the page (`exception` = uncaught error /
 * unhandled promise rejection). */
export type BrowserConsoleLevel =
  | 'log'
  | 'info'
  | 'warn'
  | 'error'
  | 'debug'
  | 'exception';

/** T76: one captured console/exception entry. UNTRUSTED page data — render as
 * plain React text only. `text`/`stack` are host-sanitized (control chars
 * escaped, 2,000/1,500-char caps); `source` is sanitized and capped. */
export interface BrowserConsoleEntry {
  id: string;
  seq: number;
  level: BrowserConsoleLevel;
  text: string;
  /** Unix epoch milliseconds. */
  timestamp: number;
  /** Uncaught-error source URL (sanitized; console.* calls have none). */
  source?: string;
  line?: number;
  column?: number;
  /** Capped stack trace (console.error(Error), uncaught errors, rejections). */
  stack?: string;
}

/** T76/T94: network entry kind — fetch, XMLHttpRequest, failed subresource,
 * or a WebSocket connection (one entry per connection, updated in place). */
export type BrowserNetworkKind = 'fetch' | 'xhr' | 'resource' | 'websocket';

/** T94: WebSocket connection state (host-validated enum). */
export type BrowserWebSocketState =
  | 'connecting'
  | 'open'
  | 'closing'
  | 'closed'
  | 'error'
  | 'failed';

/** T94: WebSocket connection metadata. Counts and payload BYTE SIZES only —
 * message payloads/frames/headers are never captured. UNTRUSTED page data
 * (`protocol`, `closeReason`, generic `error`); rendered as plain text. */
export interface BrowserWebSocketInfo {
  state: BrowserWebSocketState;
  /** Negotiated subprotocol label (empty when none was negotiated). */
  protocol: string;
  /** Successfully sent messages (a `send()` that threw is not counted). */
  sentMessages: number;
  receivedMessages: number;
  /** UTF-8 / binary payload bytes sent (clamped host-side). */
  sentBytes: number;
  receivedBytes: number;
  /** Close code (0 = not closed; 1005/1006 are browser pseudo-codes). */
  closeCode: number;
  /** Close reason: untrusted text, control-escaped, single-line, ≤200 chars. */
  closeReason: string;
  /** Generic error label (`WebSocket error`, `WebSocket closed abnormally`,
   * `WebSocket construction failed`) — never raw error text. */
  error?: string;
}

/** T88: why a text-like response body snippet was not captured. */
export type BrowserNetworkBodySkip =
  | 'not-text'
  | 'too-large'
  | 'streaming'
  | 'empty'
  | 'timeout'
  | 'unreadable'
  | 'error';

/** T76/T88/T94: one captured network entry. No request headers, cookies or request
 * bodies exist here; response headers are reduced to a safe content-type label.
 * T88 body fields (`contentType`, `bodySnippet`, `bodyTruncated`, `bodyBytes`,
 * `bodySkipped`) are returned ONLY when the caller asked for `includeBodies`
 * (default false), are text-like responses only, redacted best-effort and
 * capped at 2,000 chars / 2 KiB. T94 adds `ws` metadata for
 * `kind: 'websocket'` entries only (absent for all other kinds); payload
 * contents are never captured. UNTRUSTED page data — plain text only. */
export interface BrowserNetworkEntry {
  id: string;
  seq: number;
  kind: BrowserNetworkKind;
  method: string;
  /** Sanitized: no credentials, fragment, or token-like query values. */
  url: string;
  /** HTTP status; 0 when the request failed before a response. */
  status: number;
  /** True only for a settled 2xx response (recomputed host-side). */
  ok: boolean;
  durationMs: number;
  sizeBytes: number;
  /** Unix epoch milliseconds when the request started. */
  startedAt: number;
  /** True while a fetch/XHR is still in flight. */
  pending: boolean;
  /** Failure reason (`TypeError: …`, `Request timed out`, …). */
  error?: string;
  /** `image` | `script` | `stylesheet` | `media` | … for failed resources. */
  resourceType?: string;
  /** True when `sizeBytes` is a capped/partial measurement. */
  sizeCapped?: boolean;
  /** T94: WebSocket metadata; present only for `kind: 'websocket'`. */
  ws?: BrowserWebSocketInfo;
  /** T88: sanitized response content-type essence (e.g. `application/json`);
   * only with `includeBodies: true`. */
  contentType?: string;
  /** T88: bounded, redacted response-body snippet (only with
   * `includeBodies: true`; text-like responses only). UNTRUSTED — render as
   * plain React text, never HTML. */
  bodySnippet?: string;
  /** T88: true when the snippet was cut by a body/char/byte cap. */
  bodyTruncated?: boolean;
  /** T88: raw body bytes read for the snippet (capped at 2 KiB). */
  bodyBytes?: number;
  /** T88: why no snippet was captured for a text-like response. */
  bodySkipped?: BrowserNetworkBodySkip;
}

/** T76: result of reading (or clearing) a tab's console ring buffer. */
export interface BrowserConsoleDiagnostics {
  kind: 'console';
  tabId: string;
  /** Page URL at read time (sanitized, untrusted data). */
  url: string;
  /** Page title at read time (untrusted data). */
  title: string;
  /** False when the page has no diagnostics bridge installed yet. */
  instrumented: boolean;
  /** Returned entries, oldest → newest, at most `limit`. */
  entries: BrowserConsoleEntry[];
  /** Entries currently in the ring buffer (all levels). */
  total: number;
  /** Entries matching the level filter before `limit`. */
  matched: number;
  returned: number;
  /** error + exception entries currently in the ring buffer. */
  errors: number;
  /** Ring-buffer evictions since creation or the last clear. */
  dropped: number;
  truncated: boolean;
  /** Present only on a clear: number of entries removed. */
  cleared?: number;
}

/** T76: result of reading (or clearing) a tab's network ring buffer. */
export interface BrowserNetworkDiagnostics {
  kind: 'network';
  tabId: string;
  url: string;
  title: string;
  instrumented: boolean;
  entries: BrowserNetworkEntry[];
  total: number;
  matched: number;
  returned: number;
  /** Settled failed requests (network error/timeout or non-2xx). */
  errors: number;
  dropped: number;
  truncated: boolean;
  cleared?: number;
}

/** T76: options for reading/clearing a tab's console buffer. */
export interface BrowserConsoleReadOptions {
  owner: BrowserControl;
  /** Defaults to the active tab. */
  tabId?: string;
  /** Empty the tab's console ring buffer instead of reading it. */
  clear?: boolean;
  /** 1..=400 most-recent entries (default 100; the Dock asks for 400). */
  limit?: number;
  /** `all`/omitted = every level; otherwise one exact level. */
  level?: BrowserConsoleLevel | 'all';
}

/** T76: options for reading/clearing a tab's network buffer. */
export interface BrowserNetworkReadOptions {
  owner: BrowserControl;
  tabId?: string;
  clear?: boolean;
  /** 1..=250 most-recent entries (default 100; the Dock asks for 250). */
  limit?: number;
  /** Only settled failed requests (network error/timeout or non-2xx). */
  failedOnly?: boolean;
  /** T88: include bounded, redacted response-body snippet fields (default
   * false so the T76 payload shape is unchanged). The Dock opts in. */
  includeBodies?: boolean;
  /** T88: per-entry snippet char cap when `includeBodies` is true (1..=2000,
   * default 2000). */
  maxBodyChars?: number;
}

/** T76: read or clear a tab's bounded console diagnostics (default: active
 * tab). The host re-validates/re-redacts the page payload and throws clean
 * errors for no page, unknown tabs, or invalid limits/levels. */
export function readBrowserConsole(
  options: BrowserConsoleReadOptions,
): Promise<BrowserConsoleDiagnostics> {
  return invoke<BrowserConsoleDiagnostics>('browser_console', {
    owner: options.owner,
    tabId: options.tabId ?? options.owner.tab_id,
    clear: options.clear ?? false,
    limit: options.limit ?? null,
    level: options.level ?? null,
  });
}

/** T76: read or clear a tab's bounded network diagnostics (default: active
 * tab). Same trust/validation rules as `readBrowserConsole`. */
export function readBrowserNetwork(
  options: BrowserNetworkReadOptions,
): Promise<BrowserNetworkDiagnostics> {
  return invoke<BrowserNetworkDiagnostics>('browser_network', {
    owner: options.owner,
    tabId: options.tabId ?? options.owner.tab_id,
    clear: options.clear ?? false,
    limit: options.limit ?? null,
    failedOnly: options.failedOnly ?? false,
    includeBodies: options.includeBodies ?? false,
    maxBodyChars: options.maxBodyChars ?? null,
  });
}

/**
 * T88: build the current tab's HAR 1.2 JSON from the live host-side network
 * diagnostics (all ring entries, body snippets included, failed requests with
 * `status: 0` + `_error`). The host re-validates/redacts everything; the
 * returned string is intended for "Copy HAR". No request headers/cookies/body
 * or non-content-type response headers are included.
 */
export function buildBrowserHar(owner: BrowserControl): Promise<string> {
  return invoke<string>('browser_har', { tabId: owner.tab_id, owner });
}

/**
 * T88: native save dialog for a HAR export (`dialog:allow-save`), filtered to
 * `.har`. Resolves to the chosen absolute path, or `null` when the user
 * cancels or outside Tauri. Dialog failures reject so the caller can show an
 * inline error.
 */
export async function pickBrowserHarPath(defaultPath: string): Promise<string | null> {
  if (!isTauri()) {
    return null;
  }
  const { save } = await import('@tauri-apps/plugin-dialog');
  const selected = await save({
    title: 'Export HAR',
    defaultPath,
    filters: [{ name: 'HAR', extensions: ['har'] }],
  });
  return typeof selected === 'string' && selected.trim().length > 0 ? selected : null;
}

/**
 * T88: build the active tab's HAR 1.2 document host-side and atomically write
 * it to the user-selected `.har` path (`export_browser_har`). Rust validates
 * the absolute `.har` path/payload and resolves with the final written path
 * (`.har` appended when the picker omitted it). No generic filesystem plugin
 * is involved.
 */
export function exportBrowserHar(path: string, owner: BrowserControl): Promise<string> {
  return invoke<string>('export_browser_har', { path, tabId: owner.tab_id, owner });
}

/** Subscribe to `browser-state`; resolves to the unlisten function. */
export function listenBrowserState(handler: (state: BrowserState) => void): Promise<UnlistenFn> {
  return listen<BrowserState>(BROWSER_STATE_EVENT, (event) => handler(event.payload));
}

/** Tauri event emitted by browser agent tools when they navigate, asking the
 * workbench to show the Browser panel so the user sees the page. */
export const BROWSER_SHOW_PANEL_EVENT = 'browser-show-panel';

/** Subscribe to `browser-show-panel`; resolves to the unlisten function. */
export function listenBrowserShowPanel(handler: () => void): Promise<UnlistenFn> {
  return listen(BROWSER_SHOW_PANEL_EVENT, () => handler());
}

// ---------------------------------------------------------------------------
// T95 in-app browser downloads (managed `~/Downloads/TruongCode/`)
// ---------------------------------------------------------------------------

/** Tauri event carrying one `BrowserDownload` entry (requested or finished). */
export const BROWSER_DOWNLOAD_EVENT = 'browser-download';

/** Mirrors `MAX_DOWNLOAD_HISTORY` in `browser_downloads.rs`. */
export const MAX_BROWSER_DOWNLOADS = 100;

/** Lifecycle of a managed download (`on_download` only reports requested +
 * finished, so there is no byte-progress state). */
export type BrowserDownloadStatus = 'downloading' | 'completed' | 'failed';

/**
 * One managed browser download. `url` is the host-sanitized/redacted display
 * URL (never the raw URL); `filename`/`path` point inside the managed
 * `~/Downloads/TruongCode/` directory. Downloaded files are untrusted data.
 */
export interface BrowserDownload {
  /** Request order and latest update order in the native download store. */
  requested_sequence?: number;
  sequence?: number;
  /** Positive hint for the UI. Missing on older hosts. Native launch rechecks the file. */
  open_allowed?: boolean;
  /** Stable id `dl_<uuid>`; accepted by `open_browser_download` / `reveal_browser_download`. */
  id: string;
  /** Browser tab id at request time. */
  tab_id: string | null;
  /** Display label of the requesting tab (e.g. `Tab 2`), kept after tab close. */
  tab_label: string | null;
  /** Redacted display URL (credentials/secret query values/fragment removed). */
  url: string;
  /** Sanitized final filename inside the managed directory. */
  filename: string;
  /** Absolute managed destination path. */
  path: string;
  status: BrowserDownloadStatus;
  /** Unix epoch milliseconds when the download was requested. */
  requested_at: number;
  /** Unix epoch milliseconds when it finished (completed or failed). */
  finished_at: number | null;
  /** Final file size in bytes when verified after completion. */
  size_bytes: number | null;
  /** Clean generic failure text; `null` otherwise. */
  error: string | null;
}

/** `browser_downloads` / `clear_browser_downloads` result (newest-first). */
export interface BrowserDownloadsSnapshot {
  /** Revision of the latest full list. Individual events do not advance this barrier. */
  sequence?: number;
  entries: BrowserDownload[];
  /** History cap (100); live event updates trim to this limit. */
  max_entries: number;
}

/** Empty snapshot before the first read / outside Tauri. */
export const EMPTY_BROWSER_DOWNLOADS: BrowserDownloadsSnapshot = {
  entries: [],
  max_entries: MAX_BROWSER_DOWNLOADS,
};

/** List managed browser downloads, newest first (manager-level; persists across
 * tab switches/tab close, in memory only). */
export function readBrowserDownloads(): Promise<BrowserDownloadsSnapshot> {
  return invoke<BrowserDownloadsSnapshot>('browser_downloads');
}

/** Clear finished download history (completed + failed entries). Files are
 * never deleted; in-flight downloads keep running and stay listed. */
export function clearBrowserDownloads(): Promise<BrowserDownloadsSnapshot> {
  return invoke<BrowserDownloadsSnapshot>('clear_browser_downloads');
}

/** Open a completed managed download with the OS default handler (entry id
 * only; the host re-verifies the file is inside the managed directory and not
 * a symlink). User-triggered only — nothing is auto-opened. */
export function openBrowserDownload(id: string): Promise<void> {
  return invoke<void>('open_browser_download', { id });
}

/** Reveal a completed managed download in the system file manager (same id-only
 * containment guard as `openBrowserDownload`). */
export function revealBrowserDownload(id: string): Promise<FileLaunchNotice> {
  return invoke<FileLaunchNotice>('reveal_browser_download', { id });
}

/** Subscribe to `browser-download` (one entry per requested/finished event). */
export function listenBrowserDownload(
  handler: (entry: BrowserDownload) => void,
): Promise<UnlistenFn> {
  return listen<BrowserDownload>(BROWSER_DOWNLOAD_EVENT, (event) => handler(event.payload));
}

// ---------------------------------------------------------------------------
// T107: env secrets (Settings → Secrets)
// ---------------------------------------------------------------------------

/** T107: scope an env secret lives in (`project` overrides `global`). */
export type EnvSecretScope = 'project' | 'global';

/**
 * T107: write-only metadata for one stored env secret. Never carries the
 * value, its length or a hash — the host only ever returns these three fields.
 */
export interface EnvSecretDto {
  /** Environment variable name (`[A-Z][A-Z0-9_]{0,63}`). */
  name: string;
  /** `global` or `project`. */
  scope: EnvSecretScope;
  /** Unix epoch milliseconds when the value was last set or rotated. */
  updated_at: number;
}

/**
 * T107: Settings → Secrets overview for the active workspace: metadata only,
 * split by scope. Values never appear in any IPC response.
 */
export interface EnvSecretsOverview {
  /** Canonical workspace root that project secrets are keyed by. */
  workspace_path: string;
  /** Basename shown in the Project section. */
  workspace_name: string;
  /** Global-scope secrets, sorted by name. */
  global: EnvSecretDto[];
  /** Project-scope secrets for the active workspace, sorted by name. */
  project: EnvSecretDto[];
  /** Maximum number of secrets allowed per scope. */
  max_per_scope: number;
}

/** T107: create or rotate one env secret. `value` is write-only: sent only in `set_env_secret`, never shown again, never logged. */
export interface EnvSecretInput {
  /** Environment variable name (`[A-Z][A-Z0-9_]{0,63}`). */
  name: string;
  /** Secret value (write-only). */
  value: string;
  /** `project` (default in the UI) or `global`. */
  scope: EnvSecretScope;
  /** Optional active-workspace guard: must match the host's displayed workspace. */
  workspace_path?: string | null;
}

/**
 * T107: list env-secret metadata (global + project for the active workspace).
 * Values, lengths and hashes are never returned.
 */
export function listEnvSecrets(): Promise<EnvSecretsOverview> {
  return invoke<EnvSecretsOverview>('list_env_secrets');
}

/**
 * T107: create or rotate one env secret in the active workspace's project
 * scope or in the global scope. The value travels only in this request, is
 * stored in the host's `0600` secrets file and is never echoed. Resolves with
 * refreshed metadata.
 */
export function setEnvSecret(input: EnvSecretInput): Promise<EnvSecretsOverview> {
  return invoke<EnvSecretsOverview>('set_env_secret', {
    name: input.name,
    value: input.value,
    scope: input.scope,
    workspacePath: input.workspace_path ?? null,
  });
}

/**
 * T107: remove one env secret from the project or global scope and resolve
 * with refreshed metadata. Removing a missing name is an idempotent success.
 */
export function removeEnvSecret(
  name: string,
  scope: EnvSecretScope,
  workspacePath: string | null = null,
): Promise<EnvSecretsOverview> {
  return invoke<EnvSecretsOverview>('remove_env_secret', { name, scope, workspacePath });
}

/** System hint for Auto keyboard behavior, never persisted or forwarded. */
export async function screenReaderActive(): Promise<boolean> {
  return isTauri() && await invoke<boolean>('screen_reader_active') === true;
}
