// Typed bridge to the in-process Rust runtime exposed by
// `apps/desktop/src-tauri` (T3.1). Every command is a thin `invoke` wrapper —
// all accounting, provider, tool, permission, session and snapshot logic lives
// in Rust. Keep this file as the single source of truth for the JS/Rust wire
// shapes when building the real UI (T3.2).
import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';

/** Tauri event name carrying every `AgentEvent` emitted by the runtime event bus. */
export const AGENT_EVENT_NAME = 'agent-event';

// ---------------------------------------------------------------------------
// Core serde values (snake_case, matching `opencode-core`)
// ---------------------------------------------------------------------------

export type AgentMode = 'build' | 'plan' | 'explore';
export type PermissionAction =
  | 'read'
  | 'edit'
  | 'glob'
  | 'grep'
  | 'shell'
  | 'webfetch'
  | 'subagent';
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
      truncated: boolean;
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

// ---------------------------------------------------------------------------
// DTOs returned by the desktop host (`src-tauri/src/dto.rs`)
// ---------------------------------------------------------------------------

export interface SessionDto {
  id: string;
  parent_id: string | null;
  title: string;
  mode: AgentMode;
  model_id: string;
  created_at: number;
  updated_at: number;
}

export interface MessageDto {
  id: string;
  session_id: string;
  role: Role;
  parts: MessagePart[];
  created_at: number;
}

export interface ModelDto {
  id: string;
  provider: string;
  context_window: number;
  max_output: number;
  supports_thinking: boolean;
  supports_caching: boolean;
  input_cost_per_mtok: number;
  output_cost_per_mtok: number;
}

/** Full workspace state returned by `bootstrap`, `set_model` and `open_workspace`. */
export interface WorkspaceSnapshot {
  /** Normalized (`/`) canonical workspace path used as the session/approval key. */
  workspace_path: string;
  /** Currently selected model id. */
  model_id: string;
  /** Effective agent mode for the active/next session. */
  mode: AgentMode;
  /** True while a turn is running. */
  busy: boolean;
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
  session: SessionDto;
  messages: MessageDto[];
  /** Effective model used for the next turn in this session. */
  model_id: string;
  /** Effective mode used for the next turn in this session. */
  mode: AgentMode;
}

/** Returned by `send_prompt`; the turn runs in the background and streams over `agent-event`. */
export interface SendPromptResult {
  session_id: string;
}

/** Returned by `undo_snapshot`. */
export interface UndoResult {
  session_id: string;
  snapshot_id: string;
  restored_files: string[];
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
      truncated: boolean;
      diff?: string;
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
// Commands. Tauri renames snake_case Rust arguments to camelCase JS keys by
// default: `session_id` → `sessionId`, `request_id` → `requestId`,
// `model_id` → `modelId`. Returned payloads use snake_case fields.
// ---------------------------------------------------------------------------

export function bootstrap(): Promise<WorkspaceSnapshot> {
  return invoke<WorkspaceSnapshot>('bootstrap');
}

/** Start a turn. Refused with a clean error while another turn is running. */
export function sendPrompt(prompt: string): Promise<SendPromptResult> {
  return invoke<SendPromptResult>('send_prompt', { prompt });
}

/** Cancel the active turn. Resolves to false when no turn was running. */
export function cancelTurn(): Promise<boolean> {
  return invoke<boolean>('cancel_turn');
}

/** Answer a pending `permission_requested` event. Resolves to whether it was delivered. */
export function replyPermission(
  requestId: string,
  decision: PermissionDecision,
): Promise<boolean> {
  return invoke<boolean>('reply_permission', { requestId, decision });
}

/** Switch the active/live mode (UI exposes build and plan). Returns the effective mode. */
export function switchMode(mode: AgentMode): Promise<AgentMode> {
  return invoke<AgentMode>('switch_mode', { mode });
}

export function listSessions(): Promise<SessionDto[]> {
  return invoke<SessionDto[]>('list_sessions');
}

export function listModels(): Promise<ModelDto[]> {
  return invoke<ModelDto[]>('list_models');
}

/** Create a new empty session and make it active. */
export function newSession(): Promise<SessionDetail> {
  return invoke<SessionDetail>('new_session');
}

/** Make an existing workspace session active and return its stored transcript. */
export function loadSession(sessionId: string): Promise<SessionDetail> {
  return invoke<SessionDetail>('load_session', { sessionId });
}

/** Rebuild the runtime for another catalog model; keeps the workspace and active session. */
export function setModel(modelId: string): Promise<WorkspaceSnapshot> {
  return invoke<WorkspaceSnapshot>('set_model', { modelId });
}

/** Rebuild the runtime for another project directory. `path` is an absolute directory path. */
export function openWorkspace(path: string): Promise<WorkspaceSnapshot> {
  return invoke<WorkspaceSnapshot>('open_workspace', { path });
}

/** Restore the latest snapshot of the active (or given) session. Pass `null` for the active session. */
export function undoSnapshot(sessionId: string | null = null): Promise<UndoResult> {
  return invoke<UndoResult>('undo_snapshot', { sessionId });
}

/** Subscribe to every runtime `AgentEvent`; resolves to an unlisten function. */
export function listenAgentEvents(handler: (event: AgentEvent) => void): Promise<UnlistenFn> {
  return listen<AgentEvent>(AGENT_EVENT_NAME, (event) => handler(event.payload));
}
