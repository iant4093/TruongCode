// Workbench state reducer for the TruongCode desktop UI.
//
// Rust owns the agent loop, permissions, sessions, snapshots and token
// accounting. This module is a pure *projection*: it folds `AgentEvent`s into
// ledger view models for live streaming and rebuilds the same models from
// `bootstrap` / `load_session` snapshots so the UI can always resync.
//
// Design rules:
//  * Every state transition returns a new object (React state friendly).
//  * Events are routed by session id. Stale events from a previous turn or a
//    subagent child session never leak into the visible transcript.
//  * `turn_finished` clears optimistic streaming state; the host then calls
//    `bootstrap()` and applies the snapshot. Per-turn stop notices and live-only
//    timings and legacy live diffs survive that resync. Saved native
//    changes have a separate, display-only authorization on each result.
//  * No business logic lives here: no permission decisions, no accounting, no
//    session persistence. The reducer only mirrors what Rust reported.

import type {
  AgentEvent,
  MessageDto,
  AgentMode,
  AgentOption,
  AttachmentInput,
  LspDiagnostic,
  ModelDto,
  PermissionRequest,
  ReasoningEffort,
  ReasoningVariant,
  SendPromptResult,
  SessionDetail,
  SessionDto,
  WorkspaceSnapshot,
} from '../contract';
import { appendLiveText } from './liveText';
import { displaySummary, projectTodos, reconcileTodos, restoreTodos, type TodoView } from './todos';
import { updateDiagnostics } from './lspDiagnostic';
import { permissionRootFor } from './accessMode';
import { restoreToolChanges } from './toolChangesSaved';
import { resolveTool, type ToolOwner } from './toolSelection';
import { recentReceipts, validExternalPrompt, type ExternalPrompt, type PromptReceipts } from './sessionHandoff';
import { afterCompaction, emptyContext, measureStep, reportedStep, restoreContext, type ContextHistory } from './contextUsage';
import { checkedEstimate, matchedEstimate, type PendingEstimate } from './contextEstimate';
import { recordTokens, stepSource } from './turnTokens';
import {
  addUsage,
  buildTurnsFromMessages,
  requestAttachments,
  savedTailOwner,
  savedTurnRequest,
  collectToolExtras,
  conflictingTool,
  createTurn,
  isTimelineHiddenTool,
  toolKey,
  turnStopNotice,
  type LedgerBlock,
  type NoticeKind,
  type NoticeView,
  type ToolStepView,
  type TurnRequest,
  type TurnView,
  projectToolResult,
} from './ledger';
import { backgroundReport } from './backgroundReport';
import { trackPendingContext } from './localContextHistory';
import { activeAgentLabel } from './toolSummary';
import { permissionActionLabel, permissionDecisionLabel } from './permission';
import {
  sessionSubtreeIds,
  sessionTitle,
  sortSessionsNewestFirst,
  upsertSession,
} from './sessions';
import { activeSteer, hydrateSteer, type Steering } from './steering';
import { captureModelFallback, readPicker, type ModelFallback } from './modelSelection';

/** Everything the workbench renders for the active workspace. */
export interface WorkbenchState extends TodoView {
  steering?: Steering;
  contextHistory: ContextHistory;
  pendingEstimate?: PendingEstimate;
  workspacePath: string;
  modelId: string;
  modelFallback?: ModelFallback;
  picker?: WorkspaceSnapshot['picker'];
  /** Pending chat selection before the active primary agent's override. */
  draftModelId?: string;
  mode: AgentMode;
  /**
   * T65: selected primary agent for the active chat (`'build'` or a custom
   * primary agent name) and the loaded custom primary agents offered by the
   * composer picker / `@` menu. `agents` is empty when no custom primaries
   * exist (picker hidden, `⌘.` no-op).
   */
  agent: string;
  /** The workspace's automatic agent. An explicit Build choice may differ. */
  defaultAgent: string;
  agents: AgentOption[];
  /** Current reasoning-effort variant (T6.1); null = Default. */
  reasoningEffort: ReasoningEffort | null;
  /** Selectable variants for the active model, `Default` first. */
  reasoningVariants: ReasoningVariant[];
  busy: boolean;
  cancelling: boolean;
  /** Pre-stream backoff for the displayed session, never a transcript entry. */
  retryStatus: string | null;
  retryOwner?: { messageId: string; attempt: number };
  /** Transient preparation only. Never append provisional calls to the ledger. */
  toolInput?: { messageId: string; label: string } | null;
  /**
   * T56/T70: legacy single running id — the displayed session's id when `busy`,
   * otherwise the first running session (stable order), else null. New code
   * uses `runningSessionIds`.
   */
  runningSessionId: string | null;
  /**
   * T70: every session currently running a turn (may span workspaces/models);
   * drives per-session tab/sidebar/Home/Inbox running indicators and the
   * per-session background-finish/hidden-cache routing.
   */
  runningSessionIds: string[];
  activeSessionId: string | null;
  activeSession: SessionDto | null;
  sessions: SessionDto[];
  models: ModelDto[];
  warnings: string[];
  turns: TurnView[];
  diagnostics: Record<string, LspDiagnostic[]>;
  /** FIFO queue of permission requests; the head is the open modal. */
  permissions: PermissionRequest[];
  /** Dismissible inline banners at the top of the ledger. */
  alerts: NoticeView[];
  /** Inline ledger notices not attached to a turn (command rejections, …). */
  ledgerNotices: NoticeView[];
  selectedToolCallId: string | null;
  selectedToolOwner?: ToolOwner | null;
  settledChanges?: ReadonlySet<string>;
  /** Screen-reader status announcement for the last meaningful transition. */
  announcement: string;
  /** Turn currently receiving deltas (optimistic send or live events). */
  streamingTurnId: string | null;
  /** Recent durable request identities for this workspace only. */
  recentReceipts?: PromptReceipts;
  /** Monotonic id source for notices / live turns. */
  counter: number;
}

/**
 * T70: all running session ids for a board state. Falls back to the legacy
 * single `runningSessionId` (or `busy` + active session for optimistic sends)
 * for partial/older fixtures that predate `runningSessionIds`.
 */
export function runningSessionIdsOf(
  state: Pick<WorkbenchState, 'runningSessionIds' | 'runningSessionId' | 'busy' | 'activeSessionId'>,
): string[] {
  const list = state.runningSessionIds;
  if (Array.isArray(list)) return list;
  const legacy = state.runningSessionId ?? (state.busy ? state.activeSessionId : null);
  return legacy === null ? [] : [legacy];
}

/** T70: legacy single running id — displayed session when busy, else first. */
export function legacyRunningId(
  ids: readonly string[],
  activeSessionId: string | null,
  displayedBusy: boolean,
): string | null {
  if (displayedBusy && activeSessionId !== null && ids.includes(activeSessionId)) {
    return activeSessionId;
  }
  return ids[0] ?? null;
}

/**
 * T70: mark `sessionId` as running without changing what is displayed (used by
 * hidden queue auto-drain after `send_prompt_to_session` is accepted, so the
 * later hidden `turn_finished` is recognised for toast/unread/resync).
 */
export function markSessionRunning(state: WorkbenchState, sessionId: string): WorkbenchState {
  const ids = runningSessionIdsOf(state);
  if (ids.includes(sessionId)) return state;
  const nextIds = [...ids, sessionId];
  return {
    ...state,
    runningSessionIds: nextIds,
    runningSessionId: legacyRunningId(nextIds, state.activeSessionId, state.busy),
  };
}

/**
 * T90: react to the first event of a host-started background-shell auto-resume
 * turn. Such a turn is not started by any local send, so the running set does
 * not know about it. The synthetic completion notice is admitted as
 * `steer_injected`; when it belongs to a **known, non-displayed, top-level**
 * session that is not already running, add it to the running set so the
 * sidebar/Inbox/tabs show Working and `turn_finished` takes the normal hidden
 * finish path (unread mark + toast + hidden resync).
 *
 * Returns `state` unchanged for the displayed session (its transcript is
 * updated directly), an already-running session (normal T70 steer / hidden
 * queue drain), a subagent child, an unknown session, or any other event.
 */
export function markHiddenAutoResumeRunning(
  state: WorkbenchState,
  event: AgentEvent,
): WorkbenchState {
  if (event.type !== 'steer_injected') return state;
  if (state.activeSessionId === event.session_id) return state;
  if (runningSessionIdsOf(state).includes(event.session_id)) return state;
  const knownTopLevel = state.sessions.some(
    (session) => session.id === event.session_id && session.parent_id === null,
  );
  if (!knownTopLevel) return state;
  return markSessionRunning(state, event.session_id);
}

export function initialState(): WorkbenchState {
  return {
    workspacePath: '',
    contextHistory: emptyContext(),
    modelId: '',
    mode: 'build',
    agent: 'build',
    defaultAgent: 'build',
    agents: [],
    reasoningEffort: null,
    reasoningVariants: [],
    busy: false,
    cancelling: false,
    retryStatus: null, retryOwner: undefined,
    toolInput: null,
    runningSessionId: null,
    runningSessionIds: [],
    activeSessionId: null,
    activeSession: null,
    sessions: [],
    models: [],
    warnings: [],
    turns: [],
    todos: [],
    diagnostics: {},
    permissions: [],
    alerts: [],
    ledgerNotices: [],
    selectedToolCallId: null,
    announcement: '',
    streamingTurnId: null,
    counter: 0,
  };
}

// ---------------------------------------------------------------------------
// Small immutable helpers
// ---------------------------------------------------------------------------

function nextId(state: WorkbenchState, prefix: string): { id: string; counter: number } {
  const counter = state.counter + 1;
  return { id: `${prefix}-${counter}`, counter };
}

function updateTurn(
  state: WorkbenchState,
  turnId: string,
  update: (turn: TurnView) => TurnView,
): WorkbenchState {
  const index = state.turns.findIndex((turn) => turn.id === turnId);
  if (index < 0) {
    return state;
  }
  const turns = state.turns.slice();
  turns[index] = update(turns[index]);
  return { ...state, turns };
}

/** The turn that inline notices/errors should attach to. */
function activeTurnId(state: WorkbenchState): string | null {
  if (state.streamingTurnId !== null) {
    const streaming = state.turns.find((turn) => turn.id === state.streamingTurnId);
    if (streaming) {
      return streaming.id;
    }
  }
  return state.turns.length > 0 ? state.turns[state.turns.length - 1].id : null;
}

/** Whether streaming events may open/extend a turn (guards late events). */
function acceptsStreamingEvents(state: WorkbenchState): boolean {
  if (state.busy || state.streamingTurnId !== null) {
    return true;
  }
  if (state.turns.length === 0) {
    return true;
  }
  return state.turns[state.turns.length - 1].status === 'streaming';
}

/** Session-scoped events only apply to the visible session. */
function sessionMatches(state: WorkbenchState, sessionId: string): boolean {
  if (state.activeSessionId !== null) {
    return state.activeSessionId === sessionId;
  }
  // T71: an ephemeral new-thread draft (no session yet) can be displayed while
  // another session's turn keeps running in the background (T64). Its events —
  // deltas, tools, errors, turn_finished — must never bleed into the empty
  // draft board (`turn_finished` is handled by the background path below).
  if (state.runningSessionId !== null) {
    return false;
  }
  return state.busy || state.streamingTurnId !== null || state.turns.length === 0;
}

function ensureStreamingTurn(
  state: WorkbenchState,
  now: number,
): { state: WorkbenchState; turnId: string } {
  if (state.streamingTurnId !== null) {
    const existing = state.turns.find((turn) => turn.id === state.streamingTurnId);
    if (existing) {
      if (existing.status !== 'streaming') {
        return {
          state: updateTurn(state, existing.id, (turn) => ({ ...turn, status: 'streaming' })),
          turnId: existing.id,
        };
      }
      return { state, turnId: existing.id };
    }
  }
  const last = state.turns[state.turns.length - 1];
  if (last && last.status === 'streaming') {
    return { state: { ...state, streamingTurnId: last.id }, turnId: last.id };
  }
  const counter = state.counter + 1;
  const turnId = `live-${counter}`;
  const turn = createTurn(turnId, null, now);
  return {
    state: {
      ...state,
      counter,
      turns: [...state.turns, turn],
      streamingTurnId: turnId,
      busy: true,
      steering: state.steering === undefined || state.busy ? state.steering : { kind: 'recover' },
      cancelling: false,
      retryStatus: null, retryOwner: undefined,
      toolInput: null,
    },
    turnId,
  };
}

// A shorter snapshot is not evidence that the missing blocks were live.
// Only the reducer can mark a block, without retaining a copy of its text.
const liveBlocks = new WeakSet<LedgerBlock>();

/** Append text/reasoning deltas to the trailing block of the same kind/message. */
function appendDelta(
  turn: TurnView,
  kind: 'text' | 'reasoning',
  messageId: string,
  delta: string,
): TurnView {
  const last = turn.blocks[turn.blocks.length - 1];
  if (last && last.kind === kind && last.messageId === messageId) {
    const blocks = turn.blocks.slice();
    const next = appendLiveText(last, delta);
    if (liveBlocks.has(last)) liveBlocks.add(next);
    blocks[blocks.length - 1] = next;
    return { ...turn, blocks };
  }
  const seq = turn.sequence;
  const block: LedgerBlock =
    kind === 'text'
      ? {
          kind: 'text',
          id: `${messageId}:text:${seq}`,
          seq,
          messageId,
          text: delta,
        }
      : {
          kind: 'reasoning',
          id: `${messageId}:reasoning:${seq}`,
          seq,
          messageId,
          text: delta,
        };
  liveBlocks.add(block);
  return {
    ...turn,
    blocks: [...turn.blocks, block],
    sequence: seq + 1,
  };
}

type ToolEvent = Extract<AgentEvent, { type: 'tool_call_started' | 'tool_call_completed' }>;

function acceptsToolEvent(state: WorkbenchState, event: ToolEvent) {
  const { message_id: message, call_id: call, name } = event;
  if (!acceptsStreamingEvents(state) || typeof message !== 'string' || !message.trim() ||
      typeof call !== 'string' || !call.trim() || typeof name !== 'string' || !name.trim() ||
      state.settledChanges?.has(toolKey(message, call))) return false;
  // Check before opening a turn or clearing pending progress. An old
  // receipt must never create a new step in a later conversation turn.
  let pending = false;
  for (let i = state.turns.length - 1; i >= 0; i--) {
    const turn = state.turns[i];
    for (const tool of turn.tools) {
      if (tool.callId !== call) continue;
      if (tool.messageId !== message) {
        if (tool.status === 'running') pending = true;
        continue;
      }
      if (turn.id !== state.streamingTurnId || tool.name !== name || tool.changeChecked || tool.exitCode !== undefined) {
        return false;
      }
      if (tool.resultId) {
        // A legacy snapshot can arrive before the corresponding diff.
        // Only fill that missing field on an otherwise identical success.
        return event.type === 'tool_call_completed' && tool.status === 'completed' && !tool.diff &&
          !tool.truncated && !tool.isError && !tool.images.length && !isTimelineHiddenTool(name) &&
          event.output === tool.output && event.is_error === false && event.truncated === false &&
          (event.cancelled === undefined || event.cancelled === false) && event.exit_code === undefined &&
          !event.images?.length && !!event.diff?.trim();
      }
      if (tool.status === 'running') return true;
      // A conflicting live diff revokes the file link, including any
      // pending read that was authorized by the old row.
      if (tool.status === 'completed' && tool.diff && event.type === 'tool_call_completed' &&
          event.diff !== undefined && event.diff !== tool.diff) return true;
      // Keep the first terminal receipt. Only a revised start followed by
      // conflicting results can change it, and only to an unknown outcome.
      return !!tool.revisedStart && (tool.status === 'completed' || tool.status === 'error') &&
        event.type === 'tool_call_completed' && (event.output !== tool.output || event.is_error !== tool.isError ||
          !!event.cancelled || event.truncated !== tool.truncated || (event.diff ?? null) !== tool.diff ||
          !!event.images?.length || tool.images.length > 0);
    }
  }
  // A different assistant may reuse the ID after a completed step,
  // even when a missed start leaves only its receipt in the stream.
  return event.type === 'tool_call_started' || !pending;
}

function updateToolByCallId(
  state: WorkbenchState,
  callId: string,
  update: (tool: ToolStepView) => ToolStepView,
): WorkbenchState {
  const turnIndex = state.turns.findIndex(turn => turn.id === state.streamingTurnId);
  if (turnIndex < 0) return state;
  const turn = state.turns[turnIndex];
  // Progress has no assistant ID. Do not guess between pending calls
  // or fall back to an older step when the latest one already finished.
  let index = -1;
  for (let i = turn.tools.length - 1; i >= 0; i--) {
    const tool = turn.tools[i];
    if (tool.callId !== callId) continue;
    if (index < 0) {
      if (tool.status !== 'running') return state;
      index = i;
    } else if (tool.status === 'running') return state;
  }
  if (index < 0) return state;
  const next = update(turn.tools[index]);
  if (next === turn.tools[index]) return state;
  const tools = turn.tools.slice();
  tools[index] = next;
  const turns = state.turns.slice();
  turns[turnIndex] = { ...turn, tools };
  return { ...state, turns };
}

function startToolCall(
  turn: TurnView,
  event: Extract<AgentEvent, { type: 'tool_call_started' }>,
  now: number,
): TurnView {
  if (isTimelineHiddenTool(event.name)) event = { ...event, arguments: null };
  const existingIndex = turn.tools.findIndex((tool) =>
    tool.callId === event.call_id && tool.messageId === event.message_id);
  if (existingIndex >= 0) {
    const existing = turn.tools[existingIndex];
    const argumentsText = prettyJsonArguments(event.arguments);
    const tools = turn.tools.slice();
    tools[existingIndex] = {
      ...existing,
      arguments: event.arguments ?? null,
      argumentsText,
      ...(argumentsText !== existing.argumentsText && { revisedStart: true, progress: '', foregroundAt: undefined }),
      startedAt: existing.startedAt ?? now,
    };
    return { ...turn, tools };
  }
  const seq = turn.sequence;
  const tool: ToolStepView = {
    callId: event.call_id,
    messageId: event.message_id,
    name: event.name,
    arguments: event.arguments ?? null,
    argumentsText: prettyJsonArguments(event.arguments),
    status: 'running',
    progress: '',
    output: '',
    isError: false,
    truncated: false,
    images: [],
    diff: null,
    durationMs: null,
    startedAt: now,
    finishedAt: null,
    seq,
  };
  return { ...turn, sequence: seq + 1, tools: [...turn.tools, tool] };
}

function prettyJsonArguments(value: unknown): string {
  try {
    return JSON.stringify(value, null, 2) ?? 'null';
  } catch {
    return 'null';
  }
}

function completeToolCall(
  turn: TurnView,
  event: Extract<AgentEvent, { type: 'tool_call_completed' }>,
  now: number,
): TurnView {
  const index = turn.tools.findIndex((tool) =>
    tool.callId === event.call_id && tool.messageId === event.message_id);
  const previous = index >= 0 ? turn.tools[index] : null;
  if (previous && previous.status !== 'running') {
    const tools = turn.tools.slice();
    tools[index] = previous.resultId ? { ...previous, diff: event.diff ?? null }
      : previous.revisedStart ? conflictingTool(event.message_id, event.call_id, event.name, previous.seq)
      : { ...previous, diff: null, changeChecked: true };
    return { ...turn, tools };
  }
  const { name } = event;
  const result = projectToolResult(event, previous?.images, previous?.revisedStart ? undefined : previous?.arguments);
  const seq = previous ? previous.seq : turn.sequence;
  const completed: ToolStepView = {
    callId: event.call_id,
    messageId: event.message_id,
    ...(previous?.revisedStart && { revisedStart: true }),
    name,
    arguments: previous?.arguments ?? null,
    argumentsText: previous?.argumentsText ?? 'null',
    ...result,
    progress: '',
    diff: result.isError || result.exitCode !== undefined || isTimelineHiddenTool(name)
      ? null : event.diff ?? previous?.diff ?? null,
    durationMs:
      previous?.startedAt !== null && previous?.startedAt !== undefined
        ? Math.max(0, now - previous.startedAt)
        : (previous?.durationMs ?? null),
    startedAt: previous?.startedAt ?? null,
    finishedAt: now,
    seq,
  };
  const tools = previous
    ? [...turn.tools.slice(0, index), completed, ...turn.tools.slice(index + 1)]
    : [...turn.tools, completed];
  return {
    ...turn,
    tools,
    sequence: previous ? turn.sequence : turn.sequence + 1,
  };
}

// ---------------------------------------------------------------------------
// Notices / alerts
// ---------------------------------------------------------------------------

/** Append one inline notice (to a turn when known, otherwise to the ledger). */
export function addNotice(
  state: WorkbenchState,
  turnId: string | null,
  kind: NoticeKind,
  text: string,
  options: { alert?: boolean } = {},
): WorkbenchState {
  const { id, counter } = nextId(state, 'notice');
  const notice: NoticeView = { id, kind, text };
  let next: WorkbenchState = { ...state, counter };
  if (turnId) {
    next = updateTurn(next, turnId, (turn) => ({
      ...turn,
      notices: [...turn.notices, notice],
    }));
  } else {
    next = { ...next, ledgerNotices: [...next.ledgerNotices, notice] };
  }
  if (options.alert) {
    next = { ...next, alerts: [...next.alerts, { ...notice, id: `${id}-alert` }] };
  }
  return next;
}

/** Add a dismissible top-of-ledger banner. */
export function pushAlert(state: WorkbenchState, kind: NoticeKind, text: string): WorkbenchState {
  const { id, counter } = nextId(state, 'alert');
  return {
    ...state,
    counter,
    alerts: [...state.alerts, { id, kind, text }],
  };
}

/** Add an inline ledger notice (not tied to a turn). */
export function pushLedgerNotice(
  state: WorkbenchState,
  kind: NoticeKind,
  text: string,
): WorkbenchState {
  const { id, counter } = nextId(state, 'ledger');
  return {
    ...state,
    counter,
    ledgerNotices: [...state.ledgerNotices, { id, kind, text }],
  };
}

export function dismissAlert(state: WorkbenchState, id: string): WorkbenchState {
  const alerts = state.alerts.filter((alert) => alert.id !== id);
  return alerts.length === state.alerts.length ? state : { ...state, alerts };
}

export function dismissLedgerNotice(state: WorkbenchState, id: string): WorkbenchState {
  const ledgerNotices = state.ledgerNotices.filter((notice) => notice.id !== id);
  return ledgerNotices.length === state.ledgerNotices.length
    ? state
    : { ...state, ledgerNotices };
}

/** Drop one queued permission request (used when the runtime says it is stale). */
export function dismissPermission(state: WorkbenchState, requestId: string): WorkbenchState {
  const permissions = state.permissions.filter((request) => request.id !== requestId);
  return permissions.length === state.permissions.length ? state : { ...state, permissions };
}

/**
 * Render a command rejection in both places the card requires: an accessible
 * banner above the ledger and an inline ledger notice.
 */
export function commandFailed(state: WorkbenchState, message: string): WorkbenchState {
  const withAlert = pushAlert(state, 'error', message);
  return addNotice(withAlert, null, 'error', message);
}

export function setCancelling(state: WorkbenchState, cancelling: boolean): WorkbenchState {
  return state.cancelling === cancelling ? state : { ...state, cancelling, pendingEstimate: undefined };
}

export function selectTool(state: WorkbenchState, callId: string | null, clicked?: ToolStepView): WorkbenchState {
  const selection = resolveTool(state.turns, callId, undefined, clicked);
  if (clicked && !selection) return state;
  if (state.selectedToolCallId === callId && selectedTool(state) === (selection?.tool ?? null)) return state;
  return { ...state, selectedToolCallId: callId, selectedToolOwner: selection?.owner ?? null };
}

/** Follow a completion only if the visible streaming step received it.
 * A late callback or a worker can carry the same provider call id. */
export function followToolDiff(
  state: WorkbenchState, event: Extract<AgentEvent, { type: 'tool_call_completed' }>,
): WorkbenchState {
  if (event.cancelled || !event.diff?.trim() || event.session_id !== state.activeSessionId || !state.streamingTurnId) return state;
  const turn = state.turns.find((entry) => entry.id === state.streamingTurnId);
  const step = turn?.tools.find((tool) => !tool.changeChecked && tool.messageId === event.message_id &&
    tool.callId === event.call_id && tool.name === event.name && tool.diff === event.diff);
  return step ? selectTool(state, step.callId, step) : state;
}

/** Apply the effective mode returned by `switch_mode` to the visible state. */
export function setMode(state: WorkbenchState, mode: AgentMode): WorkbenchState {
  const activeSession =
    state.activeSession && state.activeSession.id === state.activeSessionId
      ? { ...state.activeSession, mode }
      : state.activeSession;
  const sessions = state.sessions.map((session) =>
    session.id === state.activeSessionId ? { ...session, mode } : session,
  );
  const picker = state.picker && mode !== state.mode ? null : state.picker;
  return { ...state, mode, activeSession, sessions, picker, announcement: `Mode set to ${mode}.` };
}

/**
 * Reasoning variant that follows `current` (null = Default) in catalog order,
 * wrapping from the strongest effort back to Default. Non-reasoning models
 * expose only Default and return null, so callers can no-op instead of
 * pretending to cycle.
 */
export function nextReasoningVariant(
  variants: readonly ReasoningVariant[],
  current: ReasoningEffort | null,
): ReasoningVariant | null {
  if (variants.length <= 1) return null;
  const currentId = current ?? 'default';
  const index = variants.findIndex((variant) => variant.id === currentId);
  return variants[(index + 1) % variants.length] ?? null;
}

// ---------------------------------------------------------------------------
// Optimistic send + command transitions
// ---------------------------------------------------------------------------

/**
 * Add an optimistic request card before `send_prompt` resolves. The runtime
 * persists the real user message; the first streaming event attaches to this
 * turn and a post-turn `bootstrap` replaces it with the stored transcript.
 */
export function beginOptimisticTurn(
  state: WorkbenchState,
  prompt: string,
  now: number = Date.now(),
  attachments: readonly AttachmentInput[] = [],
  proofs?: ReadonlyMap<AttachmentInput, string>,
): WorkbenchState {
  return beginRequest(state, prompt, now, attachments, 'optimistic', null, proofs);
}

function beginRequest(
  state: WorkbenchState, prompt: string, now: number,
  attachments: readonly AttachmentInput[], origin: 'optimistic' | 'handoff',
  requestId: string | null = null,
  proofs?: ReadonlyMap<AttachmentInput, string>,
): WorkbenchState {
  const counter = state.counter + 1;
  const id = `${origin}-${counter}`;
  const request = { id: requestId, text: prompt, createdAt: now, ...requestAttachments(attachments, origin === 'optimistic') };
  if (origin === 'optimistic') trackPendingContext(request, state.activeSessionId, attachments, proofs);
  const turn = createTurn(id, request, now);
  // T70: optimistically include the displayed session in the running set (it
  // may already contain other sessions' turns). A fresh draft has no id yet;
  // `adoptSentSession` adds the created session when the IPC reply lands.
  const current = runningSessionIdsOf(state);
  const runningSessionIds =
    state.activeSessionId !== null && !current.includes(state.activeSessionId)
      ? [...current, state.activeSessionId]
      : current;
  return {
    ...state,
    counter,
    busy: true,
    pendingEstimate: undefined,
    steering: state.steering === undefined ? undefined : { kind: origin === 'optimistic' ? 'sending' : 'recover' },
    cancelling: false,
    retryStatus: null, retryOwner: undefined,
    toolInput: null,
    runningSessionIds,
    runningSessionId: state.activeSessionId ?? legacyRunningId(runningSessionIds, null, false),
    streamingTurnId: id,
    turns: [...state.turns, turn],
  };
}

/** Undo an optimistic turn when `send_prompt` rejects before starting. */
export function rollbackOptimisticTurn(state: WorkbenchState, turnId: string): WorkbenchState {
  const turns = state.turns.filter((turn) => turn.id !== turnId);
  // T70: drop the optimistic displayed-session marker again (other sessions'
  // running turns stay in the set).
  const runningSessionIds = runningSessionIdsOf(state).filter(
    (id) => id !== state.activeSessionId,
  );
  return {
    ...state,
    turns,
    busy: false,
    pendingEstimate: undefined,
    steering: state.steering === undefined ? undefined : null,
    cancelling: false,
    retryStatus: null, retryOwner: undefined,
    toolInput: null,
    runningSessionIds,
    runningSessionId: legacyRunningId(runningSessionIds, state.activeSessionId, false),
    streamingTurnId: state.streamingTurnId === turnId ? null : state.streamingTurnId,
  };
}

/**
 * T55: add the optimistic transcript entry for a steer accepted by
 * `steer_prompt` while a turn is running.
 *
 * The steered user message is shown immediately as its own request card marked
 * `Steered` (it is **not** a queued follow-up). It does not take over
 * `streamingTurnId` yet: the current step's remaining text/tool events still
 * belong to the running turn. `steer_injected` (which carries the same
 * message id) later confirms the entry and moves the streaming target to it;
 * a snapshot rebuild produces the same turn (with `steered` re-derived), so
 * nothing is duplicated on resync/reload.
 */
export function beginSteerTurn(
  state: WorkbenchState,
  steer: { messageId: string; text: string },
  now: number = Date.now(),
): WorkbenchState {
  const id = `turn-${steer.messageId}`;
  if (state.turns.some((turn) => turn.id === id || turn.request?.id === steer.messageId)) {
    return state;
  }
  const turn: TurnView = {
    ...createTurn(
      id,
      { id: steer.messageId, text: steer.text, createdAt: now, steered: true },
      now,
    ),
    steerPending: true,
  };
  return { ...state, turns: [...state.turns, turn], announcement: 'Steered the running turn.' };
}

/** Remove only the untouched optimistic card after a confirmed withdrawal.
 * Persisted messages, tools and the current streaming target are never discarded. */
export function removePendingSteer(state: WorkbenchState, messageId: string, text: string): WorkbenchState {
  const id = 'turn-' + messageId;
  const pending = state.turns.find((turn) => turn.id === id);
  if (!pending?.steerPending || state.streamingTurnId === id || !pending.request?.steered ||
      pending.request.id !== messageId || pending.request.text !== text || pending.steps ||
      pending.tools.length || pending.blocks.length || pending.notices.length) return state;
  return { ...state, turns: state.turns.filter((turn) => turn !== pending), announcement: 'Steer withdrawn.' };
}

/**
 * The first receipt is the owner of a newly created root. An early event
 * can contradict that receipt, never authorize adoption on its own.
 */
export function matchesFirstSend(
  receipt: SendPromptResult,
  board: Pick<WorkbenchState, 'sessions' | 'activeSession'>,
  early: readonly AgentEvent[],
  reviewedAt?: number,
): boolean {
  const id = receipt.session_id;
  const time = receipt.created_session_at === undefined ? reviewedAt : receipt.created_session_at;
  if (time !== undefined && (!Number.isSafeInteger(time) || time < 0 ||
      (reviewedAt !== undefined && reviewedAt !== time))) return false;
  const matches = (row: SessionDto) => row.id !== id ||
    (row.parent_id === null && (time === undefined || row.created_at === time));
  return (!board.activeSession || matches(board.activeSession)) && board.sessions.every(matches) &&
    early.every((event) => event.type !== 'session_created' || event.session_id !== id ||
      (event.parent_id === null && event.workspace_path === receipt.created_workspace &&
       (time === undefined || event.created_at === time)));
}

/**
 * Adopt the session returned by `send_prompt` when no session was active yet.
 * Never overrides a session the user has already switched to.
 */
export function adoptSentSession(
  state: WorkbenchState,
  sessionId: string,
  now: number = Date.now(),
): WorkbenchState {
  // T70: only mark the session running while the optimistic turn is still
  // live (a super-fast turn_finished may already have settled it before the
  // IPC reply landed). Other sessions' running ids are preserved.
  const current = runningSessionIdsOf(state);
  const runningSessionIds = state.busy
    ? current.includes(sessionId)
      ? current
      : [...current, sessionId]
    : current;
  if (state.activeSessionId !== null) {
    if (state.activeSessionId !== sessionId) {
      return {
        ...state,
        runningSessionIds,
        runningSessionId: legacyRunningId(runningSessionIds, state.activeSessionId, state.busy),
      };
    }
    const nextLegacy = legacyRunningId(runningSessionIds, state.activeSessionId, state.busy);
    return state.runningSessionId === nextLegacy &&
      state.runningSessionIds === runningSessionIds
      ? state
      : { ...state, runningSessionIds, runningSessionId: nextLegacy };
  }
  const existing = state.sessions.find((session) => session.id === sessionId) ?? null;
  const created_at = existing?.created_at ?? now;
  const activeSession: SessionDto = existing ?? {
    id: sessionId,
    parent_id: null,
    title: '',
    mode: state.mode,
    model_id: state.draftModelId ?? state.modelId,
    created_at,
    updated_at: now,
  };
  return {
    ...state,
    runningSessionIds,
    runningSessionId: state.busy
      ? sessionId
      : legacyRunningId(runningSessionIds, sessionId, false),
    activeSessionId: sessionId,
    activeSession,
    picker: state.picker === undefined ? undefined : null,
    sessions: upsertSession(state.sessions, activeSession),
  };
}

// ---------------------------------------------------------------------------
// Snapshot / session-detail hydration
// ---------------------------------------------------------------------------

export interface SnapshotOptions {
  /** Drop session-scoped extras (used when switching workspace/session). */
  fresh?: boolean;
  /** A rename can arrive while a committed display waits for user input.
   * Only its titles may cross to an otherwise fresh board. */
  titleSource?: Pick<WorkbenchState, 'workspacePath' | 'sessions'>;
  /** Rewinds replace the conversation even when the chat ID stays the same. */
  resetTodos?: boolean;
  /** A background finish may race the displayed prompt's first save. */
  optimistic?: { request: TurnRequest; sending: boolean };
}

// Rendered blocks and attachment descriptors contain only scalar fields.
// Compare them in place without serializing or copying large image data.
function sameRows<T extends object>(old?: readonly T[], next?: readonly T[]) {
  return old === next || (!!old && !!next && old.length === next.length && old.every((row, i) => {
    const keys = Object.keys(row) as (keyof T)[];
    return keys.length === Object.keys(next[i]).length &&
      keys.every(key => Object.hasOwn(next[i], key) && row[key] === next[i][key]);
  }));
}

function sameRequest(before: TurnRequest, after: TurnRequest) {
  return before.id === after.id && before.createdAt === after.createdAt &&
    before.text === after.text && before.steered === after.steered &&
    before.report?.label === after.report?.label && before.report?.shellId === after.report?.shellId &&
    sameRows(before.images, after.images) && sameRows(before.attachments, after.attachments);
}

function sameCall(tool: ToolStepView, row: ToolStepView) {
  return tool.messageId === row.messageId && tool.callId === row.callId &&
    tool.name === row.name && tool.argumentsText === row.argumentsText && tool.output === row.output &&
    tool.isError === row.isError && tool.exitCode === row.exitCode && tool.truncated === row.truncated &&
    tool.status === row.status && sameRows(tool.images, row.images);
}

function sameSavedTurn(old: TurnView, next: TurnView, session: string) {
  const before = savedTurnRequest(old, session);
  const after = savedTurnRequest(next, session);
  return !!before && !!after && sameRequest(before, after) &&
    sameRows(old.blocks, next.blocks) && old.tools.length === next.tools.length &&
    old.tools.every((tool, i) => tool.resultId === next.tools[i].resultId && sameCall(tool, next.tools[i]));
}

/** A background completion can refresh this chat in the middle of a later
 * assistant step. Retain only that step's uncommitted blocks. All tools,
 * saved content and their permissions must come from the new projection. */
function continuesLiveStep(
  source: WorkspaceSnapshot, board: WorkbenchState, old: TurnView, saved: TurnView, admitted: boolean,
) {
  const owner = source.session;
  const run = activeSteer(board);
  if (!owner || owner.parent_id !== null || !run || source.steer_turn_id !== run.turn.turn_id ||
      !source.busy || source.running_session_ids?.filter(id => id === owner.id).length !== 1 ||
      owner.model_id !== board.activeSession?.model_id || owner.mode !== board.activeSession.mode ||
      board.streamingTurnId !== old.id || old.steerPending || !old.request ||
      board.modelId !== source.model_id || board.mode !== source.mode || board.agent !== (source.agent ?? 'build') ||
      board.reasoningEffort !== (source.reasoning_effort ?? null) ||
      old.tools.length !== saved.tools.length || old.blocks.length <= saved.blocks.length) return false;
  const listed = source.sessions.filter(row => row.id === owner.id);
  if (listed.length > 1 || listed.some(row => row.parent_id !== null || row.created_at !== owner.created_at) ||
      board.sessions.filter(row => row.id === owner.id).length > 1) return false;
  const request = savedTurnRequest(saved, owner.id);
  if (!request?.id || request.report || !progressId(request.id) || (!admitted &&
      (savedTailOwner(old.request) !== owner.id || old.id !== saved.id || !sameRequest(old.request, request)))) {
    return false;
  }

  const start = saved.blocks.length;
  const first = old.blocks[start];
  if (first.kind === 'compaction' || !progressId(first.messageId) ||
      !openPrimaryStep(board, owner.id, first.messageId) ||
      source.messages.some(row => !progressId(row.id) || row.id === first.messageId) ||
      old.sequence !== saved.sequence + old.blocks.length - start ||
      !sameRows(old.blocks.slice(0, start), saved.blocks)) return false;
  for (let i = start; i < old.blocks.length; i++) {
    const block = old.blocks[i];
    if (!liveBlocks.has(block) || block.kind === 'compaction' || block.messageId !== first.messageId ||
        block.seq !== saved.sequence + i - start) return false;
  }
  // A live tool may acquire a result id once. Never carry it across a
  // different result, or past unseen steps at the end of the snapshot.
  const end = source.messages.at(-1)?.id;
  const last = saved.blocks.at(-1);
  if (!(last && last.kind !== 'compaction' && last.messageId === end) &&
      !saved.tools.some(row => row.resultId === end)) return false;
  return old.tools.every((tool, i) => {
    const row = saved.tools[i];
    return !!row.resultId && (!tool.resultId || tool.resultId === row.resultId) &&
      !!row.messageId && !!row.callId && row.seq === tool.seq && sameCall(tool, row);
  });
}

/** Carry at most one unsaved tail. A replacement, rewind, ambiguous
 * history, or different active run always wins over the local display. */
function visibleSubmission(
  source: WorkspaceSnapshot, old: WorkbenchState, saved: TurnView[],
  expected: NonNullable<SnapshotOptions['optimistic']>,
) {
  const row = source.session;
  const turn = old.turns.at(-1);
  if (!row || row.parent_id !== null || !old.busy || old.activeSession?.id !== row.id ||
      old.activeSession.parent_id !== null || old.activeSession.model_id !== row.model_id ||
      old.activeSession.mode !== row.mode || !runningSessionIdsOf(old).includes(row.id) ||
      old.modelId !== source.model_id || old.agent !== (source.agent ?? 'build') || old.mode !== source.mode ||
      old.reasoningEffort !== (source.reasoning_effort ?? null) ||
      !turn || turn.request !== expected.request || turn.request.id !== null || turn.status !== 'streaming' ||
      turn.id !== old.streamingTurnId || !turn.id.startsWith('optimistic-') || turn.steerPending ||
      (saved.length + 1 !== old.turns.length && saved.length !== old.turns.length)) return;
  const run = activeSteer(old);
  if (!expected.sending && !run) return;
  const listed = source.sessions.filter(item => item.id === row.id);
  if (listed.length > 1 || (listed[0] && (listed[0].created_at !== row.created_at || listed[0].parent_id !== null))) return;
  if (!saved.length && source.messages.length) return;
  if (source.steer_turn_id != null && source.steer_turn_id !== run?.turn.turn_id) return;
  if (source.busy && !(source.running_session_ids ?? [source.running_session_id]).includes(row.id)) return;
  const last = old.turns.length - 1;
  for (let i = 0; i < last; i++) {
    if (!sameSavedTurn(old.turns[i], saved[i], row.id)) return;
  }
  const replacement = saved[last];
  if (!replacement) return { turn };
  // The prompt was saved before the streamed response. Carry its live
  // output over only under the same admitted turn and the exact next row.
  const request = savedTurnRequest(replacement, row.id);
  if (run && source.busy && source.steer_turn_id === run.turn.turn_id && request &&
      !request.steered && !request.report && request.text === turn.request.text &&
      sameRows(request.images, turn.request.images) && sameRows(request.attachments, turn.request.attachments)) {
    return { turn, replacement };
  }
}

// A send starts under a temporary turn id. Recreating its card on the first
// saved snapshot destroys a native text selection even if the reply is the
// same. Match every text block by both assistant message and block identity.
function sameRenderedReply(old: TurnView, next: TurnView): boolean {
  if (old.renderKey ? old.id !== next.id : !/^(optimistic|handoff|live)-/.test(old.id)) return false;
  const prior = old.blocks.filter((block) => block.kind === 'text');
  const saved = next.blocks.filter((block) => block.kind === 'text');
  return prior.length > 0 && prior.length === saved.length && prior.every((block, index) => {
    const row = saved[index];
    return !!block.messageId && !!block.text && row?.messageId === block.messageId &&
      row.id === block.id && row.text === block.text;
  });
}

function differentKnownRequests(a: TurnView, b: TurnView): boolean {
  const previous = a.request?.id;
  const next = b.request?.id;
  return previous != null && next != null && previous !== next;
}

// A saved call without a result may have already changed the workspace.
// Only the current assistant batch can still be running. Keep the display
// marker out of provider history, saved output and the activity clock.
function closeUnreportedTools(turn: TurnView, liveOwner?: string): TurnView {
  const lost = (tool: ToolStepView) =>
    tool.status === 'running' && (!liveOwner || tool.messageId !== liveOwner);
  if (!turn.tools.some(lost)) return turn;
  return {
    ...turn,
    tools: turn.tools.map(tool => !lost(tool) ? tool : {
      ...tool, status: 'unknown', progress: '', output: '', isError: false,
      // Keep independently observed timings and verified change metadata.
      // These can arrive live before the tool result is durably saved.
      images: [], truncated: false, foregroundAt: undefined,
    }),
  };
}

function settleSavedTools(turns: TurnView[], messages: readonly MessageDto[], busy: boolean): TurnView[] {
  const tail = busy ? messages.at(-1) : undefined;
  const owner = tail?.role === 'assistant' ? tail.id : undefined;
  return turns.map((turn, index) =>
    closeUnreportedTools(turn, index === turns.length - 1 ? owner : undefined));
}

function sameTitleOwner(a: SessionDto, b: SessionDto): boolean {
  return a.id === b.id && a.created_at === b.created_at && a.parent_id === b.parent_id;
}

function validRevision(time: number): boolean {
  return Number.isSafeInteger(time) && time >= 0;
}

// A snapshot may have been read just before a rename event arrived. Copy
// only the later title and sort time, never the cached owner, model or mode.
function latestTitle(row: SessionDto, known?: SessionDto | null): SessionDto {
  if (!known || typeof known.title !== 'string' || !sameTitleOwner(row, known) || !validRevision(known.updated_at) ||
      !(known.updated_at > row.updated_at)) return row;
  return { ...row, title: known.title.trim() ? known.title : row.title, updated_at: known.updated_at };
}

function uniqueRows(rows: SessionDto[]): Map<string, SessionDto | null> {
  const unique = new Map<string, SessionDto | null>();
  for (const row of rows) unique.set(row.id, unique.has(row.id) ? null : row);
  return unique;
}

/**
 * Hydrate from `bootstrap` / `set_model` / `open_workspace`.
 *
 * For a same-session resync (`fresh` false) this carries over:
 *  * inline notices + stop status for turns that already finished,
 *  * in-flight plan updates and diagnostics,
 *  * banner/ledger notices,
 *  * live-only tool diff text + measured duration (merged by call id).
 */
export function stateFromSnapshot(
  snapshot: WorkspaceSnapshot,
  previous?: WorkbenchState,
  options: SnapshotOptions = {},
): WorkbenchState {
  const fresh = options.fresh === true || previous === undefined;
  const sameSession = previous && !fresh && !!snapshot.session && previous.activeSessionId === snapshot.session.id &&
    previous.activeSession?.created_at === snapshot.session.created_at &&
    previous.workspacePath === snapshot.workspace_path &&
    snapshot.messages.every((message) => message.session_id === previous.activeSessionId);
  const previousTools = sameSession ? collectToolExtras(previous.turns, snapshot.messages) : undefined;
  let turns = buildTurnsFromMessages(snapshot.messages, previousTools, snapshot.foreground_shells,
    snapshot.session?.id ?? null, snapshot.models);
  const settledChanges = restoreToolChanges(snapshot, turns);
  // T70: `busy` is the displayed session's own busy state; `running_session_ids`
  // lists every running session. Only the displayed session's transcript
  // streams. (When a legacy/partial payload omits the list, fall back to T56's
  // single-id disambiguation.)
  const listFromWire = snapshot.running_session_ids;
  const runningSessionIds = Array.isArray(listFromWire)
    ? [...listFromWire]
    : snapshot.running_session_id !== null && snapshot.running_session_id !== undefined
      ? [snapshot.running_session_id]
      : [];
  const runningSessionId = snapshot.running_session_id ?? runningSessionIds[0] ?? null;
  const submission = sameSession && options.optimistic && !options.resetTodos
    ? visibleSubmission(snapshot, previous, turns, options.optimistic) : undefined;
  const pending = submission?.replacement ? undefined : submission?.turn;
  const viewingRunning = pending ? true : Array.isArray(listFromWire)
    ? snapshot.busy
    : runningSessionId !== null
      ? runningSessionId === (snapshot.session?.id ?? null)
      : snapshot.busy;
  turns = settleSavedTools(turns, snapshot.messages, viewingRunning);

  if (previous && !fresh) {
    turns = turns.map((turn, index) => {
      const old = previous.turns[index];
      // A rewind or a concurrent edit can replace the prompt at this index.
      if (!sameSession || !old || differentKnownRequests(old, turn)) return turn;
      // T70: a background resync can run while the DISPLAYED session's own
      // turn is still streaming (another session finished hidden). When the
      // persisted transcript only has the user message so far (no assistant
      // blocks/tools yet), keep the live turn view so in-flight text/tools are
      // not wiped until the turn ends. A rollback to a bare prompt cannot
      // revive a previously persisted step.
      if (
        old.status === 'streaming' &&
        viewingRunning &&
        turn.blocks.length === 0 &&
        turn.tools.length === 0
      ) {
        if (previous.steering?.kind === 'active' &&
            (previous.steering.turn.turn_id !== snapshot.steer_turn_id ||
             old.tools.some(tool => tool.resultId) || old.blocks.some(block => !liveBlocks.has(block)))) return turn;
        // Persistence can beat the injection event. A saved user message
        // must never be requeued when the turn subsequently finishes.
        const live = old.tools.some((tool) => tool.changeChecked)
          ? { ...old, tools: old.tools.filter((tool) => !tool.changeChecked) } : old;
        if (options.optimistic && old.id.startsWith('optimistic-')) {
          return submission?.replacement === turn
            ? { ...live, id: turn.id, renderKey: old.renderKey ?? old.id, request: turn.request }
            : turn;
        }
        return live.steerPending && turn.request?.id && live.request?.id === turn.request.id
          ? { ...live, steerPending: false } : live;
      }
      if (old.status === 'streaming' && viewingRunning && !options.resetTodos && index === turns.length - 1 &&
          continuesLiveStep(snapshot, previous, old, turn, submission?.replacement === turn)) {
        return { ...turn, blocks: old.blocks, sequence: old.sequence, renderKey: old.renderKey ?? old.id };
      }
      if (sameRenderedReply(old, turn)) {
        turn = { ...turn, renderKey: old.renderKey ?? old.id };
      }
      if (old.status === 'streaming') return turn;
      return {
        ...turn,
        status: old.status,
        notices: old.notices,
        finishedAt: old.finishedAt,
      };
    });
  }

  // Another chat can finish and cause a refresh after the receiver starts
  // streaming but before its first user message is visible in storage.
  if (pending) turns.push(pending);
  if (sameSession && viewingRunning && previous.streamingTurnId?.startsWith('handoff-') &&
      turns.length + 1 === previous.turns.length &&
      turns.every((turn, index) => turn.id === previous.turns[index].id)) {
    const received = previous.turns[turns.length];
    if (received.id === previous.streamingTurnId) turns = [...turns, received];
  }

  let streamingTurnId: string | null = null;
  if (viewingRunning && turns.length > 0) {
    const lastIndex = turns.length - 1;
    const previousTurn = previous && !fresh ? previous.turns[lastIndex] : undefined;
    const wasStreaming = !previousTurn || previousTurn.status === 'streaming' ||
      differentKnownRequests(previousTurn, turns[lastIndex]);
    if (wasStreaming) {
      if (turns[lastIndex].status !== 'streaming') {
        turns = [
          ...turns.slice(0, lastIndex),
          { ...turns[lastIndex], status: 'streaming' },
        ];
      }
      streamingTurnId = turns[lastIndex].id;
    }
  }

  // The rail can lag the displayed chat. Use the latest known title for
  // this exact owner and the displayed mode and recorded model. Never
  // promote a worker to a root if either record identifies a parent. This
  // also protects one-turn Fast consent and command-specific attachment checks.
  const displayed = snapshot.session;
  const titles = fresh ? options.titleSource : previous;
  const previousRows = titles?.workspacePath === snapshot.workspace_path
    ? uniqueRows(titles.sessions) : null;
  const sessions = sortSessionsNewestFirst(snapshot.sessions.map((item) => {
    const listed = latestTitle(latestTitle(item, displayed), previousRows?.get(item.id));
    if (!displayed || displayed.id !== listed.id) return listed;
    const parent_id = displayed.parent_id ?? listed.parent_id;
    if (listed.parent_id === parent_id && listed.mode === displayed.mode &&
        listed.model_id === displayed.model_id) return listed;
    return { ...listed, parent_id, mode: displayed.mode, model_id: displayed.model_id };
  }));
  const activeSession = displayed
    ? (sessions.find((session) => session.id === displayed.id) ?? latestTitle(displayed, previousRows?.get(displayed.id)))
    : null;
  const base = previous ?? initialState();
  const selected = sameSession ? resolveTool(turns, previous.selectedToolCallId, previous.selectedToolOwner) : null;

  const restored = hydrateSteer({
    workspacePath: snapshot.workspace_path,
    recentReceipts: recentReceipts(
      previous?.workspacePath === snapshot.workspace_path ? previous.recentReceipts : undefined,
      snapshot.messages,
    ),
    modelId: snapshot.model_id,
    picker: readPicker(snapshot.picker, previous?.picker),
    modelFallback: captureModelFallback(snapshot.workspace_path, snapshot, snapshot.models),
    contextHistory: restoreContext(snapshot.session?.id ?? null, snapshot.messages, snapshot.models, snapshot.context_policy,
      sameSession && previous.activeSession?.id === snapshot.session?.id &&
        previous.activeSession?.parent_id === null && activeSession?.parent_id === null &&
        activeSession.created_at === previous.activeSession.created_at ? previous.contextHistory.entries : undefined),
    draftModelId: snapshot.session ? undefined : snapshot.base_model_id,
    mode: snapshot.mode,
    agent: snapshot.agent ?? 'build',
    defaultAgent: snapshot.agents?.find((row) => row.name === snapshot.default_agent &&
      row.scope === 'global' && (row.mode === 'primary' || row.mode === 'all'))?.name ?? 'build',
    agents: snapshot.agents ?? [],
    reasoningEffort: snapshot.reasoning_effort ?? null,
    reasoningVariants: snapshot.reasoning_variants ?? [],
    busy: snapshot.busy,
    cancelling: false,
    retryStatus: null, retryOwner: undefined,
    toolInput: null,
    runningSessionId,
    runningSessionIds,
    activeSessionId: snapshot.session?.id ?? null,
    activeSession,
    sessions,
    models: snapshot.models,
    warnings: snapshot.warnings,
    turns,
    ...reconcileTodos(
      { workspacePath: snapshot.workspace_path, activeSessionId: displayed?.id ?? null,
        activeSession: displayed, busy: viewingRunning, turns },
      restoreTodos(displayed?.id ?? null, snapshot.messages),
      fresh || options.resetTodos ? undefined : previous,
    ),
    // A same-project resync may still replace the displayed chat, even
    // when the caller did not request a fresh reset. Never retarget a row.
    diagnostics: !fresh && displayed && base.workspacePath === snapshot.workspace_path &&
      base.activeSessionId === displayed.id && base.activeSession?.created_at === displayed.created_at &&
      activeSession?.created_at === displayed.created_at ? base.diagnostics : {},
    // T70: a resync must not drop permission prompts still pending for other
    // concurrent sessions; prompts are resolved by id through permission events.
    permissions: fresh ? [] : (previous?.permissions ?? []),
    alerts: fresh ? [] : base.alerts,
    ledgerNotices: fresh ? [] : base.ledgerNotices,
    selectedToolCallId: selected?.tool.callId ?? null,
    selectedToolOwner: selected?.owner,
    settledChanges,
    announcement: fresh ? '' : base.announcement,
    streamingTurnId,
    counter: base.counter,
  }, snapshot, previous);
  if (!pending || !previous || !displayed) return restored;
  return {
    ...restored, busy: true, cancelling: previous.cancelling, steering: previous.steering,
    retryStatus: previous.retryStatus, retryOwner: previous.retryOwner, toolInput: previous.toolInput,
    pendingEstimate: previous.pendingEstimate, runningSessionId: displayed.id,
    runningSessionIds: runningSessionIds.includes(displayed.id) ? runningSessionIds : [...runningSessionIds, displayed.id],
  };
}

/**
 * Hydrate from `load_session` / `new_session`: replaces the transcript,
 * session, effective mode and model, and closes every overlay/selection.
 *
 * T56: `busy` and `running_session_id` come from the returned `SessionDetail`
 * so returning to the running session mid-turn keeps the busy composer,
 * Stop/Steer controls and a streaming target for the last persisted turn.
 * When a *different* session is shown while a turn keeps running, its
 * transcript is not marked streaming and the global busy/running identity is
 * preserved for the tabs, sidebar and the "turn is running elsewhere" notice.
 */
export function stateFromSessionDetail(
  state: WorkbenchState,
  detail: SessionDetail,
): WorkbenchState {
  const listed = state.sessions.filter(row => row.id === detail.session.id);
  const session = latestTitle(detail.session, listed.length === 1 ? listed[0] : null);
  const busy = detail.busy === true;
  const listFromWire = detail.running_session_ids;
  const runningSessionIds = Array.isArray(listFromWire)
    ? [...listFromWire]
    : detail.running_session_id !== null && detail.running_session_id !== undefined
      ? [detail.running_session_id]
      : [];
  const runningSessionId = detail.running_session_id ?? runningSessionIds[0] ?? null;
  const viewingRunning = Array.isArray(listFromWire)
    ? busy
    : busy && runningSessionId === session.id;
  // T70: pending permission prompts for OTHER sessions are kept across a
  // display switch only while that session is still running. A prompt left
  // behind by a session that is no longer running (or was never running) is an
  // abandoned overlay and is dropped as before.
  const livePermissionRoots = busy && !runningSessionIds.includes(session.id)
    ? [...runningSessionIds, session.id] : runningSessionIds;
  const knownForPermissions = [...state.sessions, session];
  const permissions = state.permissions.filter(
    (request) =>
      livePermissionRoots.includes(request.session_id) ||
      permissionRootFor(knownForPermissions, request.session_id, null, livePermissionRoots) !== null,
  );
  let turns = settleSavedTools(
    buildTurnsFromMessages(detail.messages, undefined, detail.foreground_shells, session.id, state.models),
    detail.messages, viewingRunning,
  );
  const settledChanges = restoreToolChanges({
    workspace_path: state.workspacePath, session, sessions: state.sessions, messages: detail.messages,
  }, turns);
  let streamingTurnId: string | null = null;
  if (viewingRunning && turns.length > 0) {
    const lastIndex = turns.length - 1;
    if (turns[lastIndex].status !== 'streaming') {
      turns = [...turns.slice(0, lastIndex), { ...turns[lastIndex], status: 'streaming' }];
    }
    streamingTurnId = turns[lastIndex].id;
  }
  return hydrateSteer({
    ...state,
    activeSessionId: session.id,
    activeSession: session,
    recentReceipts: recentReceipts(state.recentReceipts, detail.messages),
    draftModelId: undefined,
    sessions: upsertSession(state.sessions, session),
    mode: detail.mode,
    modelId: detail.model_id,
    picker: readPicker(detail.picker, state.picker, true),
    modelFallback: captureModelFallback(state.workspacePath, detail, state.models),
    contextHistory: restoreContext(session.id, detail.messages, state.models, detail.context_policy),
    pendingEstimate: undefined,
    agent: detail.agent ?? 'build',
    reasoningEffort: detail.reasoning_effort ?? null,
    reasoningVariants: detail.reasoning_variants ?? [],
    busy,
    cancelling: false,
    retryStatus: null, retryOwner: undefined,
    toolInput: null,
    runningSessionId,
    runningSessionIds,
    turns,
    ...reconcileTodos({
      workspacePath: state.workspacePath, activeSessionId: session.id,
      activeSession: session, busy: viewingRunning, turns,
    }, restoreTodos(session.id, detail.messages), state),
    diagnostics: {},
    permissions,
    alerts: [],
    ledgerNotices: [],
    selectedToolCallId: null,
    selectedToolOwner: undefined,
    settledChanges,
    streamingTurnId,
    announcement: `Loaded ${sessionTitle(session)}.`,
  }, detail, state);
}

// ---------------------------------------------------------------------------
// `AgentEvent` reducer
// ---------------------------------------------------------------------------

function applySessionCreated(
  state: WorkbenchState,
  event: Extract<AgentEvent, { type: 'session_created' }>,
): WorkbenchState {
  if (state.workspacePath && event.workspace_path !== state.workspacePath) return state;
  // The host announces the new row separately from its full snapshot.
  // A late announcement has no origin, and may predate a later rename.
  const listed = state.sessions.find(row => row.id === event.session_id);
  if (listed && listed.parent_id === event.parent_id && listed.created_at === event.created_at &&
      (listed.fork_origin || listed.title.trim() || listed.updated_at > event.created_at)) return state;
  const session: SessionDto = {
    id: event.session_id,
    parent_id: event.parent_id,
    title: event.title,
    mode: event.mode,
    model_id: event.model_id,
    created_at: event.created_at,
    updated_at: event.created_at,
  };
  const sessions = upsertSession(state.sessions, session);
  // Child sessions (subagent Explore runs) are listed under their parent but
  // never become the visible session.
  const isTopLevel = event.parent_id === null;
  const shouldAdopt =
    isTopLevel && (state.activeSessionId === null || state.activeSessionId === event.session_id);
  if (!shouldAdopt) {
    if (state.activeSession?.fork_origin && state.activeSession.id === session.id) {
      return { ...state, sessions, activeSession: session };
    }
    return { ...state, sessions };
  }
  return {
    ...state,
    sessions,
    activeSessionId: event.session_id,
    activeSession: session,
    ...(state.activeSession?.created_at !== session.created_at ? { todos: [], todoInfo: undefined } : {}),
    draftModelId: undefined,
    mode: event.mode,
    modelId: event.model_id,
    picker: state.picker && (state.activeSessionId !== event.session_id ||
      state.activeSession?.created_at !== session.created_at || state.mode !== event.mode ||
      state.modelId !== event.model_id) ? null : state.picker,
  };
}

type Handoff = Extract<AgentEvent, { type: 'session_handoff' }>;

/** The receiver is a separate primary session, never a local first-send reply. */
function applySessionHandoff(state: WorkbenchState, event: Handoff, now: number): WorkbenchState {
  const { session_id: id, source_session_id: source, prompt } = event;
  if (!state.workspacePath || event.workspace_path !== state.workspacePath || !id || !source ||
      id === source || (prompt !== null && (typeof prompt !== 'string' || !prompt.trim())) ||
      [state.activeSession, ...state.sessions].some((row) =>
        row && (row.id === id || row.id === source) && row.parent_id !== null)) return state;

  // The event carries the original creation time, not a title revision. Keep
  // existing metadata, including newer local renames and the selected model.
  const listed = state.sessions.some((session) => session.id === id);
  const session: SessionDto = state.activeSession?.id === id ? state.activeSession : {
    id, parent_id: null, title: event.title, mode: event.mode, model_id: event.model_id,
    created_at: event.created_at, updated_at: event.created_at,
  };
  const next = listed ? state : { ...state, sessions: upsertSession(state.sessions, session) };
  if (prompt === null) return next;
  if (state.activeSessionId !== id) return markSessionRunning(next, id);
  // A refresh can hydrate the user message before its event is delivered.
  if (event.message_id && state.turns.some((turn) => turn.request?.id === event.message_id)) return next;
  if (state.busy && state.streamingTurnId !== null) return next;
  return {
    ...beginRequest(next, prompt, now, [], 'handoff', event.message_id ?? null),
    announcement: 'Received a prompt from another chat.',
  };
}

function applyExternalPrompt(
  state: WorkbenchState, event: ExternalPrompt, now: number,
): WorkbenchState {
  const { session_id: id, message_id: message } = event;
  if (!validExternalPrompt(state, event) || state.recentReceipts?.delivered.includes(message) ||
      state.recentReceipts?.hydrated.includes(message) ||
      runningSessionIdsOf(state).includes(id) ||
      (state.activeSessionId === id && (state.busy || state.streamingTurnId !== null || state.cancelling)) ||
      state.turns.some((turn) => turn.request?.id === message)) return state;

  const admitted = { ...state, recentReceipts: recentReceipts(state.recentReceipts, message) };
  if (state.activeSessionId !== id) return markSessionRunning(admitted, id);
  return {
    ...beginRequest(admitted, event.text, now, [], 'handoff', message),
    announcement: 'Received a prompt from another window or device.',
  };
}

/** Capture only the incoming turn. The receiver's saved history is loaded if
 * the user opens it. Never seed its transcript from the displayed chat. */
export function hiddenHandoffBoard(
  state: WorkbenchState, event: Handoff | ExternalPrompt, now: number,
): WorkbenchState | null {
  if ((event.type === 'session_handoff' && event.prompt === null) ||
      state.activeSessionId === event.session_id) return null;
  const session = state.sessions.find((row) => row.id === event.session_id);
  if (!session || session.parent_id !== null) return null;
  const target = {
    ...initialState(), workspacePath: state.workspacePath, sessions: state.sessions,
    activeSessionId: session.id, activeSession: session,
    modelId: session.model_id, mode: session.mode, models: state.models,
  };
  const received = event.type === 'external_prompt'
    ? applyExternalPrompt(target, event, now) : applySessionHandoff(target, event, now);
  return received === target ? null : received;
}

export function applySessionUpdated(
  state: WorkbenchState,
  event: Extract<AgentEvent, { type: 'session_updated' }>,
): WorkbenchState {
  const { session_id: id, updated_at: time } = event;
  if (!id || !validRevision(time) || (event.title != null && typeof event.title !== 'string')) return state;
  const rows = state.sessions.filter(row => row.id === id);
  const listed = rows[0];
  const active = state.activeSession?.id === id ? state.activeSession : null;
  if (rows.length > 1 || (!!active !== (state.activeSessionId === id)) ||
      (active && listed && !sameTitleOwner(active, listed))) return state;
  const row = active ?? listed;
  if (!row) return state;
  const title = event.title?.trim();
  const current = Math.max(row.updated_at, listed?.updated_at ?? 0);
  // A later non-title touch can arrive before the first generated name.
  // Only fill an empty label in that case, without backdating the chat.
  if (time < current && (!title || row.title.trim() || listed?.title.trim() || time < row.created_at)) {
    return state;
  }
  const updated_at = Math.max(time, current);
  const update = (item: SessionDto) => item.updated_at === updated_at && (!title || title === item.title)
    ? item : { ...item, updated_at, title: title || item.title };
  const updated = listed && update(listed);
  const activeSession = active ? (active === listed ? updated : update(active)) : state.activeSession;
  if (activeSession === state.activeSession && updated === listed) return state;
  const sessions = updated === listed ? state.sessions
    : sortSessionsNewestFirst(state.sessions.map(item => item === listed ? updated : item));
  return { ...state, sessions, activeSession };
}

function enqueuePermission(state: WorkbenchState, request: PermissionRequest): WorkbenchState {
  if (state.permissions.some((queued) => queued.id === request.id)) {
    return state;
  }
  return {
    ...state,
    permissions: [...state.permissions, request],
    announcement: `Permission requested: ${permissionActionLabel(request.action)} ${request.target}`,
  };
}

function resolvePermission(
  state: WorkbenchState,
  event: Extract<AgentEvent, { type: 'permission_resolved' }>,
): WorkbenchState {
  const request = state.permissions.find((queued) => queued.id === event.request_id) ?? null;
  const permissions = state.permissions.filter((queued) => queued.id !== event.request_id);
  let next: WorkbenchState = { ...state, permissions };
  const label = permissionDecisionLabel(event.decision);
  // T56: a permission answered for the background running session must not
  // write an inline notice into the transcript of a different viewed session.
  // The request carries its session id; attach the notice when it belongs to
  // the displayed session or one of its subagent children (or when none is
  // displayed yet).
  const viewedTree =
    state.activeSessionId === null
      ? []
      : sessionSubtreeIds(state.sessions, state.activeSessionId);
  const belongsToViewed =
    request !== null &&
    (state.activeSessionId === null || viewedTree.includes(request.session_id));
  if (request && belongsToViewed) {
    const text = `${label} — ${permissionActionLabel(request.action)} · ${request.target}`;
    next = addNotice(next, activeTurnId(next), event.decision === 'deny' ? 'warning' : 'info', text);
  }
  return { ...next, announcement: `Permission ${label.toLowerCase()}.` };
}

function applyErrorEvent(
  state: WorkbenchState,
  event: Extract<AgentEvent, { type: 'error' }>,
): WorkbenchState {
  if (event.session_id !== null && !sessionMatches(state, event.session_id)) {
    return state;
  }
  let next = state;
  if (event.session_id !== null && next.activeSessionId === null) {
    next = { ...next, activeSessionId: event.session_id };
  }
  const kind: NoticeKind = event.fatal ? 'error' : 'warning';
  next = addNotice(next, activeTurnId(next), kind, event.message, { alert: event.fatal });
  return {
    ...next,
    retryStatus: null, retryOwner: undefined,
    toolInput: null,
    announcement: `${event.fatal ? 'Error' : 'Warning'}: ${event.message}`,
  };
}

// A command child may own a separate live runner, including its synchronous
// workers. Match the host's subtree_session_ids boundary before retiring a
// parent. Ancestors still running above the finished turn cannot claim it.
function permissionsAfterFinish(state: WorkbenchState, sessionId: string): PermissionRequest[] {
  if (!state.permissions.length) return state.permissions;
  const tree = new Set(sessionSubtreeIds(state.sessions, sessionId));
  const independent = runningSessionIdsOf(state).filter(id =>
    id !== sessionId && tree.has(id) && (state.activeSessionId !== id || state.busy));
  const rows = independent.length
    ? [...uniqueRows(state.sessions).values()].filter((row): row is SessionDto =>
      !!row && Number.isSafeInteger(row.created_at) && row.created_at > 0)
    : [];
  const pending = state.permissions.filter(({ session_id }) => !tree.has(session_id) ||
    independent.length > 0 && permissionRootFor(rows, session_id, null, independent) !== null);
  return pending.length === state.permissions.length ? state.permissions : pending;
}

function applyTurnFinished(
  state: WorkbenchState,
  event: Extract<AgentEvent, { type: 'turn_finished' }>,
  now: number,
): WorkbenchState {
  const turnId = activeTurnId(state);
  const notice = turnStopNotice(event.reason, event.steps);
  // T55: a steer accepted while the turn was running shows as its own
  // streaming request card, so the finished event must settle every streaming
  // card (not only the last one) — the prior request card would otherwise stay
  // in its streaming state until the post-turn resync replaces the transcript.
  const streaming = new Set(
    state.turns.filter((turn) => turn.status === 'streaming').map((turn) => turn.id),
  );
  // T70: settle only this session's turn. Other concurrent sessions keep
  // running and their pending permission prompts stay queued.
  const runningSessionIds = runningSessionIdsOf(state).filter(
    (id) => id !== event.session_id,
  );
  let next: WorkbenchState = {
    ...state,
    busy: false,
    steering: state.steering === undefined ? undefined : null,
    cancelling: false,
    retryStatus: null, retryOwner: undefined,
    toolInput: null,
    runningSessionIds,
    runningSessionId: legacyRunningId(runningSessionIds, state.activeSessionId, false),
    streamingTurnId: null,
    permissions: permissionsAfterFinish(state, event.session_id),
  };
  if (turnId !== null && streaming.size > 0) {
    next = {
      ...next,
      turns: state.turns.map((turn) => {
        if (turn.id !== turnId && !streaming.has(turn.id)) return turn;
        return {
          ...closeUnreportedTools(turn),
          status: event.reason,
          steps: turn.id === turnId ? Math.max(turn.steps, event.steps) : turn.steps,
          finishedAt: turn.id === turnId ? now : (turn.finishedAt ?? now),
        };
      }),
    };
  }
  if (turnId) {
    next = updateTurn(next, turnId, (turn) => ({
      ...closeUnreportedTools(turn),
      status: event.reason,
      steps: Math.max(turn.steps, event.steps),
      finishedAt: now,
    }));
    if (notice !== null) {
      next = addNotice(next, turnId, notice.kind, notice.text);
    }
  } else if (notice !== null) {
    next = pushLedgerNotice(next, notice.kind, notice.text);
  }
  // Screen readers still get a completion announcement; only the visible
  // transcript stays quiet for normal completed turns.
  return { ...next, announcement: notice?.text ?? 'Turn complete.' };
}

/**
 * T56: a turn finished in a session that is **not** the displayed one.
 *
 * The viewed transcript, its selection and its notices are untouched (only
 * the running identity and any stale permission prompts are cleared); the
 * caller toasts the outcome and marks the finished session unread. The
 * finished session's persisted messages remain in SQLite and are loaded in
 * full when the user opens it.
 */
function applyBackgroundTurnFinished(
  state: WorkbenchState,
  event: Extract<AgentEvent, { type: 'turn_finished' }>,
): WorkbenchState {
  // T70: remove only the finished session from the running set. The displayed
  // session may have its own concurrent turn (busy/cancelling/streaming stay
  // untouched) and other sessions' permission prompts stay queued.
  const runningSessionIds = runningSessionIdsOf(state).filter(
    (id) => id !== event.session_id,
  );
  // A draft awaiting the first send reply has no id in the running set yet.
  const activeStillRunning = state.activeSessionId === null
    ? state.busy && state.streamingTurnId !== null
    : runningSessionIds.includes(state.activeSessionId);
  return {
    ...state,
    busy: activeStillRunning,
    cancelling: activeStillRunning ? state.cancelling : false,
    retryStatus: activeStillRunning ? state.retryStatus : null,
    retryOwner: activeStillRunning ? state.retryOwner : undefined,
    toolInput: activeStillRunning ? state.toolInput : null,
    runningSessionIds,
    runningSessionId: legacyRunningId(runningSessionIds, state.activeSessionId, activeStillRunning),
    permissions: permissionsAfterFinish(state, event.session_id),
    announcement:
      event.reason === 'completed'
        ? 'Turn finished in another session.'
        : 'Turn ended in another session.',
  };
}

/**
 * T55: a steer was admitted at a step boundary and persisted as a normal user
 * message. Confirm the optimistic entry (or create it if the event raced ahead
 * of the `steer_prompt` response) and move the streaming target to it so the
 * continuation step's text and tools land after the steered message.
 */
function applySteerInjected(
  state: WorkbenchState,
  event: Extract<AgentEvent, { type: 'steer_injected' }>,
  now: number,
): WorkbenchState {
  const id = `turn-${event.message_id}`;
  const report = backgroundReport(event.text);
  const received = {
    id: event.message_id, text: report ? '' : event.text, createdAt: now, steered: true,
    ...(report && { report }),
  };
  const existing = state.turns.findIndex(
    (turn) => turn.id === id || turn.request?.id === event.message_id,
  );
  let turns: TurnView[];
  let targetId: string;
  if (existing >= 0) {
    const current = state.turns[existing];
    // Never replace an unrelated prompt (or reinterpret an observation)
    // solely because a late event repeated its message id.
    if (current.request && !!current.request.report !== !!report &&
        !(current.steerPending && report && current.request.text === event.text)) return state;
    targetId = current.id;
    turns = state.turns.map((turn, index) =>
      index === existing
        ? {
            ...turn,
            steerPending: false,
            status: 'streaming' as const,
            request: turn.request && (!report || turn.request.report)
              ? { ...turn.request, steered: true }
              : received,
          }
        : turn,
    );
  } else {
    targetId = id;
    turns = [
      ...state.turns,
      createTurn(id, received, now),
    ];
  }
  const current = runningSessionIdsOf(state);
  const runningSessionIds =
    state.activeSessionId !== null && !current.includes(state.activeSessionId)
      ? [...current, state.activeSessionId]
      : current;
  return {
    ...state,
    turns,
    busy: true,
    steering: state.steering === undefined || state.busy ? state.steering : { kind: 'recover' },
    runningSessionIds,
    runningSessionId: state.activeSessionId ?? legacyRunningId(runningSessionIds, null, false),
    streamingTurnId: targetId,
    announcement: report?.label ?? 'Steered the running turn.',
  };
}

function openPrimaryStep(state: WorkbenchState, session: string, message: string) {
  const owner = state.activeSession;
  const { restored, recent, entries } = state.contextHistory;
  return state.busy && !state.cancelling && !!state.workspacePath && owner?.id === session &&
    state.activeSessionId === session && owner.parent_id === null && Number.isSafeInteger(owner.created_at) &&
    owner.created_at >= 0 && runningSessionIdsOf(state).includes(session) &&
    !state.sessions.some((row) => row.id === session && (row.parent_id !== null || row.created_at !== owner.created_at)) &&
    !restored?.has(message) && recent?.message !== message &&
    !entries.some((entry) => entry.estimate?.message === message || (entry.kind === 'step' && entry.message === message));
}

function progressId(id: string): boolean {
  return typeof id === 'string' && /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/.test(id) &&
    id !== '00000000-0000-0000-0000-000000000000';
}

// A provider can retry only before its first generated chunk. A restored
// turn can have text or tools even if it has no usage or step metadata.
function acceptsRetry(state: WorkbenchState, event: Extract<AgentEvent, { type: 'provider_retry' }>) {
  const { session_id: session, message_id: id, attempt, delay_ms: delay, status } = event;
  if (!progressId(session) || !progressId(id) || !Number.isSafeInteger(attempt) || attempt < 1 ||
      attempt > 0xffff_ffff || !Number.isSafeInteger(delay) || delay < 0 ||
      (status !== null && (!Number.isInteger(status) || status < 100 || status > 599)) ||
      (state.toolInput && state.toolInput.messageId !== id) ||
      (state.retryOwner && (state.retryOwner.messageId !== id || attempt < state.retryOwner.attempt)) ||
      !openPrimaryStep(state, session, id)) return false;
  return !state.turns.some(turn => turn.request?.id === id ||
    turn.blocks.some(block => block.kind !== 'compaction' && block.messageId === id) ||
    turn.tools.some(tool => tool.messageId === id ||
      (turn.id === state.streamingTurnId && tool.status === 'running')));
}

/** The app can hold a count-only event until its neighbouring step without
 * flushing streaming deltas, scheduling a render or updating an activity
 * timer. Reloading a history or switching owner makes that slot unreachable. */
export function liveContextReducer() {
  const pending = new WeakMap<ContextHistory, PendingEstimate>();
  return (board: WorkbenchState, event: AgentEvent) => {
    const original = board;
    const key = board.contextHistory;
    if ('session_id' in event && event.session_id === board.activeSessionId) {
      const received = pending.get(key);
      if (received) {
        pending.delete(key);
        board = { ...board, pendingEstimate: received };
      }
    }
    const next = applyAgentEvent(board, event);
    if (event.type !== 'context_estimated') return next;
    if (next.pendingEstimate) pending.set(key, next.pendingEstimate);
    return original;
  };
}

/**
 * Fold one `agent-event` payload into the workbench state.
 *
 * `now` is injectable so tool durations and stop timestamps are deterministic
 * in tests.
 */
export function applyAgentEvent(
  state: WorkbenchState,
  event: AgentEvent,
  now: number = Date.now(),
): WorkbenchState {
  // Only the next event for this exact session may consume the estimate.
  const pending = state.pendingEstimate;
  if (pending && 'session_id' in event && event.session_id === pending.event.session_id) {
    state = { ...state, pendingEstimate: undefined };
  }
  switch (event.type) {
    case 'context_estimated': {
      const safe = checkedEstimate(event);
      if (!safe || pending?.event.message_id === safe.message_id ||
          !openPrimaryStep(state, safe.session_id, safe.message_id)) return state;
      return { ...state, pendingEstimate: {
        event: safe, workspace: state.workspacePath, created: state.activeSession!.created_at,
        turn: state.streamingTurnId,
      } };
    }
    case 'session_created':
      return applySessionCreated(state, event);
    case 'session_handoff':
      return applySessionHandoff(state, event, now);
    case 'external_prompt':
      return applyExternalPrompt(state, event, now);
    case 'session_updated':
      return applySessionUpdated(state, event);
    case 'permission_requested':
      return enqueuePermission(state, event.request);
    case 'permission_resolved':
      return resolvePermission(state, event);
    case 'error':
      return applyErrorEvent(state, event);
    default:
      break;
  }

  const sessionId = event.session_id;
  // T56/T71: a turn that finishes in the background (the running session is
  // not the displayed one — including the ephemeral new-thread draft where
  // `activeSessionId === null` and `runningSessionId` names the background
  // turn) settles the workspace's running state without touching the viewed
  // transcript or jumping to another session.
  if (
    event.type === 'turn_finished' &&
    runningSessionIdsOf(state).includes(sessionId) &&
    sessionId !== state.activeSessionId
  ) {
    return applyBackgroundTurnFinished(state, event);
  }
  if (!sessionMatches(state, sessionId)) {
    return state;
  }
  if ((event.type === 'tool_call_started' || event.type === 'tool_call_completed') &&
      !acceptsToolEvent(state, event)) return state;
  let scoped: WorkbenchState =
    state.activeSessionId === null ? { ...state, activeSessionId: sessionId } : state;
  if (event.type === 'tool_input_progress') {
    const { pending_calls: calls, argument_bytes: bytes, message_id: id } = event;
    const { restored, recent } = state.contextHistory;
    // A count can never attach an empty draft to a thread or revive a
    // persisted response. A late clear belongs to its own message only.
    if (state.activeSessionId !== sessionId || !state.busy ||
        !progressId(id) || (state.retryOwner && state.retryOwner.messageId !== id) ||
        !Number.isSafeInteger(calls) || calls < 0 || calls > 0xffff_ffff ||
        !Number.isSafeInteger(bytes) || bytes < 0 || (calls === 0 && bytes !== 0) ||
        (state.toolInput && state.toolInput.messageId !== id)) return state;
    if (calls === 0) return state.toolInput ? { ...state, toolInput: null } : state;
    if (state.cancelling || restored?.has(id) || recent?.message === id) return state;
    const action = calls === 1 ? 'Preparing tool call' : 'Preparing ' + calls + ' tool calls';
    const size = bytes === 0 ? '' : ' · ' + (bytes < 1024 ? bytes + ' B' : Math.floor(bytes / 1024) + ' KiB');
    const label = action + size;
    if (state.toolInput?.label === label) return state;
    return {
      ...state, toolInput: { messageId: id, label }, retryStatus: null, retryOwner: undefined,
      announcement: state.announcement === state.retryStatus ? '' : state.announcement,
    };
  }
  if (event.type === 'provider_retry') {
    if (!acceptsRetry(state, event)) return state;
    const delay = event.delay_ms;
    const wait = delay >= 1000 ? ' after ' + (delay / 1000).toFixed(1) + ' s'
      : delay > 0 ? ' after ' + delay + ' ms' : '';
    const reason = event.status === null ? 'network' : 'HTTP ' + event.status;
    const label = 'Retry ' + event.attempt + wait + ' · ' + reason;
    const retryOwner = { messageId: event.message_id, attempt: event.attempt };
    return { ...state, retryStatus: label, retryOwner, toolInput: null, announcement: label };
  }
  if (event.type === 'step_finished' && reportedStep(scoped.contextHistory, event.message_id, event.step)) return scoped;
  if ((scoped.retryStatus || scoped.toolInput) &&
      (event.type === 'text_delta' || event.type === 'reasoning_delta' || event.type === 'tool_call_started' ||
       event.type === 'step_finished' || event.type === 'context_compacted' || event.type === 'steer_injected')) {
    scoped = { ...scoped, retryStatus: null, retryOwner: undefined, toolInput: null,
      announcement: scoped.announcement === scoped.retryStatus ? '' : scoped.announcement };
  }

  switch (event.type) {
    case 'text_delta':
    case 'reasoning_delta': {
      if (!acceptsStreamingEvents(scoped)) {
        return scoped;
      }
      const ensured = ensureStreamingTurn(scoped, now);
      const kind = event.type === 'text_delta' ? 'text' : 'reasoning';
      return updateTurn(ensured.state, ensured.turnId, (turn) =>
        appendDelta(turn, kind, event.message_id, event.delta),
      );
    }
    case 'tool_call_started': {
      const ensured = ensureStreamingTurn(scoped, now);
      return updateTurn(ensured.state, ensured.turnId, (turn) =>
        startToolCall(turn, event, now),
      );
    }
    case 'tool_call_progress':
      return updateToolByCallId(scoped, event.call_id, (tool) => {
        if (isTimelineHiddenTool(tool.name)) return tool;
        // The handoff registry sends this once a process has actually launched.
        // A concurrent snapshot may already have projected that exact signal.
        if (tool.name === 'bash' && event.delta === 'Running in foreground') {
          return { ...tool, progress: event.delta, foregroundAt: tool.foregroundAt ?? now };
        }
        return { ...tool, progress: tool.progress + event.delta };
      });
    case 'tool_call_completed': {
      const ensured = ensureStreamingTurn(scoped, now);
      return updateTurn(ensured.state, ensured.turnId, (turn) =>
        completeToolCall(turn, event, now),
      );
    }
    case 'diagnostics_updated':
      // A late language-server report cannot claim an idle, untitled draft.
      if (state.activeSessionId === null && !state.busy && state.streamingTurnId === null) return state;
      return {
        ...scoped,
        diagnostics: updateDiagnostics(scoped.diagnostics, event.path, event.diagnostics),
      };
    case 'context_compacted': {
      if (!acceptsStreamingEvents(scoped)) {
        return scoped;
      }
      const ensured = ensureStreamingTurn({
        ...scoped, contextHistory: afterCompaction(scoped.contextHistory),
      }, now);
      return updateTurn(ensured.state, ensured.turnId, (turn) => {
        const seq = turn.sequence;
        return {
          ...turn,
          sequence: seq + 1,
          blocks: [
            ...turn.blocks,
            { kind: 'compaction', id: `compaction-${seq}`, seq, summary: displaySummary(event.summary) },
          ],
        };
      });
    }
    case 'todo_list_updated':
      if (!state.busy || !state.workspacePath || !sessionId ||
          state.activeSessionId !== sessionId || state.activeSession?.id !== sessionId) return state;
      return { ...scoped, ...projectTodos(event.todos, 'live') };
    case 'steer_injected':
      return applySteerInjected(scoped, event, now);
    case 'step_finished': {
      if (!acceptsStreamingEvents(scoped)) {
        return scoped;
      }
      const estimate = pending && pending.workspace === scoped.workspacePath &&
        pending.created === scoped.activeSession?.created_at && (!pending.turn || pending.turn === scoped.streamingTurnId) &&
        openPrimaryStep(scoped, event.session_id, event.message_id) ? matchedEstimate(pending, event) : undefined;
      const ensured = ensureStreamingTurn({
        ...scoped,
        contextHistory: {
          ...measureStep(scoped.contextHistory, event.model_id, event.usage, scoped.models,
            event.message_id, event.cost_usd, estimate, event.step),
          recent: { message: event.message_id, step: event.step },
        },
      }, now);
      const receipt = ensured.state.contextHistory.entries.at(-1);
      const cache = receipt?.kind === 'step' ? receipt.cache : 'unspecified';
      return updateTurn(ensured.state, ensured.turnId, (turn) => ({
        ...turn,
        steps: Math.max(turn.steps, event.step),
        usage: addUsage(turn.usage, event.usage, event.cost_usd),
        ...(turn.request && !turn.request.report && !turn.steerPending && event.message_id &&
          event.session_id === scoped.activeSessionId && {
            tokens: recordTokens(turn.tokens, event.usage,
              cache === 'unspecified' ? undefined : cache === 'included', stepSource(turn, event.message_id)),
          }),
      }));
    }
    case 'turn_finished':
      return applyTurnFinished(scoped, event, now);
    default:
      return scoped;
  }
}

// ---------------------------------------------------------------------------
// Derived labels
// ---------------------------------------------------------------------------

/** Short status line for the header / composer while a turn is running. */
export function streamingLabel(state: WorkbenchState, activeWorkers = 0): string {
  if (!state.busy) {
    return '';
  }
  if (state.cancelling) return 'Stopping…';
  if (state.retryStatus) return state.retryStatus;
  if (state.toolInput) return state.toolInput.label;
  const turn =
    (state.streamingTurnId !== null
      ? state.turns.find((entry) => entry.id === state.streamingTurnId)
      : undefined) ?? state.turns[state.turns.length - 1];
  if (!turn) {
    return 'Starting turn…';
  }
  const running = [...turn.tools].reverse().find((tool) => tool.status === 'running');
  if (running) {
    return `Running ${running.name}…`;
  }
  const last = turn.blocks[turn.blocks.length - 1];
  if (last && last.kind === 'reasoning') {
    return 'Thinking…';
  }
  if (last && last.kind === 'text') {
    return 'Responding…';
  }
  return activeWorkers > 0 ? activeAgentLabel(activeWorkers) : 'Waiting for the first token…';
}

/** Whether a selected tool still exists in the transcript. */
export function selectedTool(state: WorkbenchState): ToolStepView | null {
  return resolveTool(state.turns, state.selectedToolCallId, state.selectedToolOwner)?.tool ?? null;
}
