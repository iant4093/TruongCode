// T56: helpers for viewing another session while a turn keeps running.
//
// The host owns one running turn at a time. Its identity (`running_session_id`)
// is separate from the displayed session, so the workbench can show another
// thread while the turn keeps streaming. These pure helpers:
//
//  * resolve the running session from board state (`runningSessionIdFor`);
//  * describe the running-elsewhere notice and the background-finish toast /
//    unread decision (`backgroundTurnNotice`, `runningElsewhereNotice`);
//  * reconcile the hidden running session's live in-memory TurnViews with the
//    persisted transcript returned by `load_session`/`open_session_anywhere`
//    when the user returns mid-turn (`mergeLiveTurns`). Completed chats
//    restore only the fresh messages with bounded terminal metadata.
//
// They are pure (no React, no Tauri) so Vitest can lock the behavior down.

import type {
  LspDiagnostic,
  MessageDto,
  TodoItem,
  TurnStopReason,
} from '../contract';
import { toolKey, type NoticeKind, type NoticeView, type ToolStepView, type TurnView } from './ledger';
import { applySessionUpdated, type WorkbenchState } from './workbench';
import { displaySummary, reconcileTodos } from './todos';
import { isPendingLocalRequest, matchesPendingContext } from './localContextHistory';
import { sameProjectPath } from './projects';
import { settledReceipt, restoreSettlement } from './settledSession';

/** Why a background turn ended, as shown by the background-finish toast. */
export interface BackgroundTurnNotice {
  kind: NoticeKind;
  text: string;
  /** Whether the finished session should be marked unread (never cancelled). */
  unread: boolean;
}

/**
 * The session whose turn is currently running, or `null` when idle.
 *
 * `runningSessionId` is authoritative; when a legacy/partial state only reports
 * `busy` (for example an optimistic send that has not adopted its session yet)
 * the displayed session is the running one.
 */
export function runningSessionIdFor(
  state: Pick<WorkbenchState, 'busy' | 'runningSessionId' | 'activeSessionId'>,
): string | null {
  if (!state.busy) return null;
  return state.runningSessionId ?? state.activeSessionId;
}

/** Whether the displayed session owns the running turn. */
export function isViewingRunningSession(
  state: Pick<WorkbenchState, 'busy' | 'runningSessionId' | 'activeSessionId'>,
): boolean {
  const running = runningSessionIdFor(state);
  return running !== null && state.activeSessionId === running;
}

/**
 * Whether the user is viewing another session while a turn keeps running in
 * the background. The composer is blocked and the notice is shown in this case.
 */
export function isViewingOtherWhileRunning(
  state: Pick<WorkbenchState, 'busy' | 'runningSessionId' | 'activeSessionId'>,
): boolean {
  const running = runningSessionIdFor(state);
  return running !== null && state.activeSessionId !== running;
}

/** Title fallback used by the running-elsewhere notice / background toast. */
export function runningSessionLabel(title: string | null | undefined): string {
  const trimmed = title?.trim() ?? '';
  return trimmed.length > 0 ? trimmed : 'Untitled';
}

/** The compact notice shown above the composer while viewing another session. */
export function runningElsewhereNotice(title: string | null | undefined): string {
  return `A turn is running in “${runningSessionLabel(title)}”.`;
}

/**
 * T64: viewing another session/workspace/model while a turn runs is allowed, so
 * the old "finish the running turn first" refusals are gone. The only transient
 * refusal left is a concurrent lifecycle/display switch (`another workspace
 * operation is in progress`, `workspace is being updated`). The UI shows those
 * as a quiet info toast without clearing the running turn, marking a session
 * unavailable or planting an error banner in the transcript being viewed.
 */
export function isTransientSwitchError(message: string): boolean {
  return (
    message.includes('another workspace operation is in progress') ||
    message.includes('workspace is being updated')
  );
}

/**
 * T64: whether `sessionId` is known to belong to a different workspace than the
 * one displayed. Used to route tab clicks / Go-to-running / session links for a
 * cross-project target through the cross-workspace opener (`open_session_anywhere`)
 * instead of the current-workspace `load_session`.
 *
 * The current workspace's session list wins; otherwise the cross-project Home
 * overview (and the hidden live cache for the running session) identify the
 * workspace. Unknown ids return false and are handled by the normal open path.
 */
export function sessionWorkspaceDiffersFrom(
  sessionId: string,
  current: {
    workspacePath: string;
    activeSessionId: string | null;
    activeSession?: { id: string } | null;
    sessionIds: readonly string[];
    overviewSessions: readonly { id: string; workspace_path: string }[];
    hiddenSession?: { sessionId: string; workspacePath: string } | null;
  },
): boolean {
  if (
    sessionId === current.activeSessionId ||
    current.activeSession?.id === sessionId ||
    current.sessionIds.includes(sessionId)
  ) {
    return false;
  }
  const meta = current.overviewSessions.find((session) => session.id === sessionId);
  if (meta !== undefined) return meta.workspace_path !== current.workspacePath;
  const hidden = current.hiddenSession ?? null;
  if (hidden !== null && hidden.sessionId === sessionId) {
    return hidden.workspacePath !== current.workspacePath;
  }
  return false;
}

/**
 * T78: running session ids whose turn could be mutating the displayed
 * workspace. Rewind/undo restore files in the displayed workspace, so they are
 * blocked while any of these runs.
 *
 * The active/displayed workspace's session list (`boardSessionIds`) is
 * authoritative for same-workspace ids; other running ids are resolved through
 * the cross-project overview and the hidden running-session cache. A running
 * id whose workspace cannot be resolved is treated conservatively as
 * same-workspace (the host is authoritative and refuses if it disagrees).
 */
export function sameWorkspaceRunningIdsFor(options: {
  runningSessionIds: readonly string[];
  workspacePath: string;
  boardSessionIds: readonly string[] | ReadonlySet<string>;
  activeSessionId: string | null;
  overviewSessions?: readonly { id: string; workspace_path: string }[];
  hidden?: ReadonlyMap<string, { workspacePath: string }>;
}): string[] {
  const boardIds = 'has' in options.boardSessionIds ? options.boardSessionIds : new Set(options.boardSessionIds);
  return options.runningSessionIds.filter((id) => {
    if (id === options.activeSessionId || boardIds.has(id)) return true;
    const meta = options.overviewSessions?.find((session) => session.id === id);
    if (meta !== undefined) return sameProjectPath(meta.workspace_path, options.workspacePath);
    const hidden = options.hidden?.get(id);
    if (hidden !== undefined) return sameProjectPath(hidden.workspacePath, options.workspacePath);
    return true;
  });
}

/**
 * Copy for a turn that finished while another session was displayed.
 *
 * Completed / max-steps / error finishes mark the session unread (the user was
 * not looking at it); an explicit cancel stays silent like T31's cancelled
 * turns and never marks unread. The session title is whatever the session list
 * currently knows (the detached title may land later via `session_updated`).
 */
export function backgroundTurnNotice(
  reason: TurnStopReason,
  title: string | null | undefined,
): BackgroundTurnNotice {
  const label = runningSessionLabel(title);
  switch (reason) {
    case 'completed':
      return { kind: 'success', text: `Turn finished in “${label}”.`, unread: true };
    case 'max_steps':
      return {
        kind: 'warning',
        text: `Turn stopped at the step limit in “${label}”.`,
        unread: true,
      };
    case 'error':
      return { kind: 'error', text: `Turn failed in “${label}”.`, unread: true };
    case 'cancelled':
      return { kind: 'info', text: `Turn stopped in “${label}”.`, unread: false };
  }
}

/** Persisted message ids in a transcript. */
function messageIdsOf(messages: readonly MessageDto[]): Set<string> {
  return new Set(messages.map((message) => message.id));
}

/** Persisted compaction summaries (dedupe replayed compaction blocks). */
function compactionSummariesOf(messages: readonly MessageDto[]): Set<string> {
  const summaries = new Set<string>();
  for (const message of messages) {
    for (const part of message.parts) {
      if (part.type === 'compaction') summaries.add(displaySummary(part.summary));
    }
  }
  return summaries;
}

/** A live `TurnView`-shaped view of the hidden running session. */
export interface LiveRunningView extends Pick<WorkbenchState,
  'activeSessionId' | 'activeSession' | 'workspacePath' | 'busy' | 'todoInfo' | 'selectedToolOwner'> {
  turns: readonly TurnView[];
  streamingTurnId: string | null;
  todos: readonly TodoItem[];
  diagnostics: Readonly<Record<string, LspDiagnostic[]>>;
  alerts: readonly NoticeView[];
  ledgerNotices: readonly NoticeView[];
  selectedToolCallId: string | null;
}

/** Result of merging persisted transcript with the hidden live view. */
export interface MergedLiveTranscript {
  turns: TurnView[];
  streamingTurnId: string | null;
}

type Queues<Key = string> = Map<Key, number[]>;

function enqueue<Key>(queues: Queues<Key>, key: Key, index: number) {
  const queue = queues.get(key);
  if (queue) queue.push(index);
  else queues.set(key, [index]);
}

/**
 * Index in reverse so popping the tail always selects the earliest unused
 * turn. All keys share the used bitmap. Each queue entry is skipped at most
 * once, including repeated prompts and mixed optimistic/injected steers.
 */
function indexLiveTurns(
  live: readonly TurnView[], used: Uint8Array, messages: readonly MessageDto[], sessionId?: string | null,
) {
  let localMessages: Map<string, MessageDto | null> | undefined;
  const turnIds: Queues = new Map();
  const requestIds: Queues = new Map();
  const prompts: Queues = new Map();
  const steers: Queues = new Map();
  const collisions = new Map<string, Queues<string | null>>();
  for (let i = live.length - 1; i >= 0; i--) {
    const turn = live[i];
    const request = turn.request;
    if (used[i] || request?.report) continue;
    if (request && isPendingLocalRequest(request)) {
      // This turn has no persisted ID yet and the placeholder prompt does
      // not include the upload. Exclude it from all loose text/ID matches.
      if (!localMessages) {
        localMessages = new Map();
        for (const message of messages) {
          localMessages.set(message.id, localMessages.has(message.id) ? null : message);
        }
      }
      continue;
    }
    enqueue(turnIds, turn.id, i);
    if (!request) continue;
    if (request.id !== null) enqueue(requestIds, request.id, i);
    else enqueue(request.steered ? steers : prompts, request.text, i);
  }

  function first(queue?: number[]): number {
    if (!queue) return -1;
    while (queue.length && used[queue[queue.length - 1]]) queue.pop();
    return queue.length ? queue[queue.length - 1] : -1;
  }

  return (turn: TurnView, position: number): number => {
    const id = turn.request?.id ?? null;
    const candidates = turnIds.get(turn.id);
    const direct = first(candidates);
    if (direct !== -1 && candidates) {
      const owner = live[direct].request?.id ?? null;
      if (id === null || owner === null || owner === id) return direct;
      // A reused turn id cannot override a known message id. Partition this
      // bucket only on conflict so duplicate ids cannot cause repeated scans.
      let byOwner = collisions.get(turn.id);
      if (!byOwner) {
        byOwner = new Map();
        for (const i of candidates) enqueue(byOwner, live[i].request?.id ?? null, i);
        collisions.set(turn.id, byOwner);
      }
      const exact = first(byOwner.get(id));
      const pending = first(byOwner.get(null));
      if (exact !== -1 && (pending === -1 || exact < pending)) return exact;
      if (pending !== -1) return pending;
    }
    if (id !== null) {
      const match = first(requestIds.get(id));
      if (match !== -1) return match;
      const message = localMessages?.get(id);
      const expected = live[position]?.request;
      if (message && expected && turn.request && !used[position] &&
          matchesPendingContext(expected, turn.request, message, sessionId)) return position;
    }
    const request = turn.request;
    return request ? first((request.steered ? steers : prompts).get(request.text)) : -1;
  };
}

/** Report text is deliberately empty. It must not collide with a pending
 * image prompt or supply a fallback identity. Prefer the restored row on
 * conflicting or repeated IDs and discard stale cache extras for that ID. */
function matchReports(saved: readonly TurnView[], live: readonly TurnView[], used: Uint8Array) {
  const owners = new Map<string, { saved?: TurnView | null; live?: number | null }>();
  for (const turns of [saved, live]) {
    for (const { request } of turns) {
      if (request?.report && request.id) owners.set(request.id, {});
    }
  }
  if (!owners.size) return;
  for (const turn of saved) {
    const entry = turn.request?.id && owners.get(turn.request.id);
    if (entry) entry.saved = entry.saved === undefined ? turn : null;
  }
  for (let i = 0; i < live.length; i++) {
    const request = live[i].request;
    const entry = request?.id && owners.get(request.id);
    if (!entry || entry.saved === undefined) continue;
    used[i] = 1;
    entry.live = entry.live === undefined ? i : null;
  }
  return (turn: TurnView) => {
    const entry = turn.request?.id && owners.get(turn.request.id);
    if (!entry) return undefined;
    return entry.saved === turn && turn.request?.report && entry.live != null &&
      live[entry.live].request?.report && live[entry.live].id === turn.id ? entry.live : -1;
  };
}

/** A single call can be rekeyed on persistence. Once a call id is reused,
 * its assistant message is required to distinguish outputs and live extras. */
function indexToolCalls(persisted: readonly TurnView[], live: readonly TurnView[]) {
  const repeated = new Set<string>();
  const seen = new Set<string>();
  const owners = new Map<string, string>();
  for (const turns of [persisted, live]) {
    seen.clear();
    for (const turn of turns) {
      for (const tool of turn.tools) {
        if (seen.has(tool.callId)) repeated.add(tool.callId);
        seen.add(tool.callId);
        if (turn.request?.id) {
          const owner = owners.get(tool.callId);
          if (owner && owner !== turn.request.id) repeated.add(tool.callId);
          owners.set(tool.callId, turn.request.id);
        }
      }
    }
  }
  const key = (tool: ToolStepView) =>
    toolKey(repeated.has(tool.callId) ? tool.messageId : null, tool.callId);
  const saved = new Set<string>();
  for (const turn of persisted) for (const tool of turn.tools) saved.add(key(tool));
  return { key, saved };
}

/**
 * Merge one persisted turn with its live counterpart:
 *  * persisted blocks/tools/request stay authoritative (real message ids,
 *    images, tool results), while live-only blocks (the in-flight assistant
 *    message that is not persisted yet) and live-only tools are appended;
 *  * live timing, status and legacy diff text can fill in missing details.
 *    A saved change check always takes precedence over the cache;
 *  * status and stop notices come from the live view so a background
 *    finish/cancel/error keeps its outcome when the user opens the session;
 *  * `steerPending` is preserved for optimistic steers that were not injected.
 */
function mergeTurn(
  persisted: TurnView,
  live: TurnView,
  persistedMessageIds: ReadonlySet<string>,
  persistedCompactions: ReadonlySet<string>,
  calls: ReturnType<typeof indexToolCalls>,
): TurnView {
  if (persisted === live) return persisted;
  let sequence = persisted.sequence;
  let blocks = persisted.blocks;
  for (const block of live.blocks) {
    if (block.kind === 'compaction') {
      if (persistedCompactions.has(block.summary)) continue;
      const seq = sequence;
      sequence += 1;
      if (blocks === persisted.blocks) blocks = blocks.slice();
      blocks.push({ ...block, id: `compaction-extra-${seq}`, seq });
      continue;
    }
    if (persistedMessageIds.has(block.messageId)) continue;
    if (blocks === persisted.blocks) blocks = blocks.slice();
    // Keep the immutable delta block's identity across a tab round trip.
    // A different feed position invalidates its continuity with this step.
    blocks.push(block.seq === sequence ? block : { ...block, seq: sequence });
    sequence += 1;
  }

  let tools = persisted.tools;
  if (live.tools.length) {
    const liveTools = new Map(live.tools.map((tool) => [calls.key(tool), tool]));
    const checked = new Set<string>();
    for (let i = 0; i < persisted.tools.length; i++) {
      const tool = persisted.tools[i];
      if (tool.changeChecked) checked.add(tool.callId);
      const current = liveTools.get(calls.key(tool));
      // A prior live diff or cancellation cannot resolve competing
      // receipts for a single ID in the saved batch.
      if (tool.conflictingResults || !current || current.conflictingResults || current.name !== tool.name ||
          (current.resultId && (current.resultId !== tool.resultId || current.messageId !== tool.messageId)) ||
          (live.request?.id && persisted.request?.id && live.request.id !== persisted.request.id)) continue;
      // Never lend an old diff or cancellation to a rekeyed call. The
      // stored result wins. Only an unresolved, exactly matching call can
      // receive a live stop while waiting for the result to be persisted.
      if (current.status === 'cancelled' || tool.status === 'cancelled') {
        if (current.status !== 'cancelled' || !current.isError || !tool.messageId ||
            tool.messageId !== current.messageId || !persisted.request?.id ||
            persisted.request.id !== live.request?.id) continue;
        if (tool.status !== 'cancelled') {
          if (tool.resultId || (tool.status !== 'running' && tool.status !== 'unknown')) continue;
          if (tools === persisted.tools) tools = tools.slice();
          tools[i] = {
            ...tool, status: 'cancelled', isError: true, progress: '', output: current.output,
            truncated: current.truncated, images: [], diff: null, foregroundAt: undefined,
            durationMs: current.durationMs, startedAt: current.startedAt, finishedAt: current.finishedAt,
          };
          continue;
        }
      }
      if (current.exitCode !== undefined && !tool.resultId) {
        if (tool.name !== 'bash' || !tool.messageId || tool.messageId !== current.messageId ||
            tool.argumentsText !== current.argumentsText || !persisted.request?.id ||
            persisted.request.id !== live.request?.id || (tool.status !== 'running' && tool.status !== 'unknown')) continue;
        if (tools === persisted.tools) tools = tools.slice();
        tools[i] = {
          ...tool, status: current.status, exitCode: current.exitCode, isError: false, progress: '', output: current.output,
          truncated: current.truncated, images: [], diff: null, foregroundAt: undefined,
          durationMs: current.durationMs, startedAt: current.startedAt, finishedAt: current.finishedAt,
        };
        continue;
      }
      const diff = tool.status === 'cancelled' || tool.exitCode !== undefined ? null :
        tool.changeChecked || current.changeChecked ? tool.diff : current.diff ?? tool.diff;
      const durationMs = current.durationMs ?? tool.durationMs;
      const startedAt = current.startedAt ?? tool.startedAt;
      const finishedAt = current.finishedAt ?? tool.finishedAt;
      if (diff === tool.diff && durationMs === tool.durationMs &&
          startedAt === tool.startedAt && finishedAt === tool.finishedAt) continue;
      if (tools === persisted.tools) tools = tools.slice();
      tools[i] = { ...tool, diff, durationMs, startedAt, finishedAt };
    }
    for (const tool of live.tools) {
      if (tool.changeChecked || calls.saved.has(calls.key(tool)) || checked.has(tool.callId)) continue;
      if (tools === persisted.tools) tools = tools.slice();
      tools.push({ ...tool, seq: sequence++ });
    }
  }

  const request = persisted.request ?? live.request;
  const notices = live.notices.length ? live.notices : persisted.notices;
  const steps = Math.max(persisted.steps, live.steps);
  const startedAt = persisted.startedAt ?? live.startedAt;
  const finishedAt = live.finishedAt ?? persisted.finishedAt;
  const before = persisted.usage;
  const usage = live.usage;
  // Completed history normally has no new data. Preserve its object identities
  // for memoized turn cards, including when both loads rebuilt equal totals.
  if (request === persisted.request && blocks === persisted.blocks && tools === persisted.tools &&
      notices === persisted.notices && steps === persisted.steps && startedAt === persisted.startedAt &&
      finishedAt === persisted.finishedAt && live.status === persisted.status && !live.steerPending &&
      before.inputTokens === usage.inputTokens && before.outputTokens === usage.outputTokens &&
      before.cacheReadTokens === usage.cacheReadTokens && before.cacheWriteTokens === usage.cacheWriteTokens &&
      before.costUsd === usage.costUsd) return persisted;

  return {
    ...persisted, request, blocks, tools, notices, usage, steps, status: live.status,
    startedAt, finishedAt, sequence, ...(live.steerPending && { steerPending: true }),
  };
}

/**
 * Reconcile the persisted transcript of a session with the live view cached
 * while its turn ran hidden.
 *
 * Used when returning to a session whose turn is still running. The persisted
 * messages are the source of truth (so nothing is duplicated and each has its real
 * id); the live view contributes the in-flight assistant blocks/tools that are
 * not persisted yet plus status, stop notices, diffs and durations.
 *
 * When `live` is `null` (for example after an app reload where no cache
 * exists) the persisted turns are returned unchanged.
 */
export function mergeLiveTurns(
  persistedMessages: readonly MessageDto[],
  persistedTurns: readonly TurnView[],
  live: (Pick<LiveRunningView, 'turns' | 'streamingTurnId'> & Partial<Pick<LiveRunningView, 'activeSessionId'>>) | null,
): MergedLiveTranscript {
  if (live === null) {
    return { turns: [...persistedTurns], streamingTurnId: null };
  }
  const persistedMessageIds = messageIdsOf(persistedMessages);
  const persistedCompactions = compactionSummariesOf(persistedMessages);
  const calls = indexToolCalls(persistedTurns, live.turns);
  const usedLive = new Uint8Array(live.turns.length);
  const reportMatch = matchReports(persistedTurns, live.turns, usedLive);
  const matchLiveTurn = indexLiveTurns(live.turns, usedLive, persistedMessages, live.activeSessionId);
  let streamingTurnId: string | null = null;
  const turns: TurnView[] = [];

  for (const persisted of persistedTurns) {
    const liveIndex = reportMatch?.(persisted) ??
      (persisted.request?.report ? -1 : matchLiveTurn(persisted, turns.length));
    if (liveIndex < 0) {
      turns.push(persisted);
      continue;
    }
    usedLive[liveIndex] = 1;
    const liveTurn = live.turns[liveIndex];
    if (liveTurn.id === live.streamingTurnId) streamingTurnId = persisted.id;
    turns.push(
      mergeTurn(
        persisted,
        liveTurn,
        persistedMessageIds,
        persistedCompactions,
        calls,
      ),
    );
  }

  // Live-only turns: optimistic steers that were not injected/persisted yet
  // (or an optimistic request the persisted transcript does not contain).
  for (let index = 0; index < live.turns.length; index += 1) {
    if (usedLive[index]) continue;
    const liveTurn = live.turns[index];
    if (liveTurn.id === live.streamingTurnId) streamingTurnId = liveTurn.id;
    // A removed history row has no authority on this new snapshot.
    const tools = liveTurn.tools.filter((tool) => !tool.changeChecked &&
      (!tool.messageId || !persistedMessageIds.has(tool.messageId)));
    turns.push(tools.length === liveTurn.tools.length ? liveTurn : { ...liveTurn, tools });
  }

  if (live.streamingTurnId !== null && streamingTurnId === null) {
    streamingTurnId = turns.at(-1)?.id ?? null;
  }
  for (let i = turns.length - 1; streamingTurnId === null && i >= 0; i--) {
    if (turns[i].status === 'streaming') streamingTurnId = turns[i].id;
  }

  return { turns, streamingTurnId };
}

function sameCachedOwner(board: WorkbenchState, live: LiveRunningView): boolean {
  const id = board.activeSessionId;
  return !!id && board.activeSession?.id === id && live.activeSessionId === id &&
    live.activeSession?.id === id && board.activeSession.created_at === live.activeSession.created_at &&
    board.activeSession.parent_id === live.activeSession.parent_id &&
    board.workspacePath === live.workspacePath;
}

/**
 * Apply the hidden live cache's non-transcript state (todos, diagnostics,
 * alerts, selection) to a freshly hydrated board for the same session. Kept
 * small and explicit so callers only carry what belongs to that session.
 */
export function overlayLiveSessionExtras(
  board: WorkbenchState,
  live: LiveRunningView,
): WorkbenchState {
  if (!sameCachedOwner(board, live)) return board;
  const cached = live.activeSession;
  if (cached && board.activeSession && cached.updated_at > board.activeSession.updated_at) {
    board = applySessionUpdated(board, {
      type: 'session_updated', session_id: cached.id, title: cached.title, updated_at: cached.updated_at,
    });
  }
  return {
    ...board,
    ...reconcileTodos(board, board, live),
    diagnostics: { ...live.diagnostics },
    alerts: [...live.alerts],
    ledgerNotices: [...live.ledgerNotices],
    selectedToolCallId: live.selectedToolCallId,
    selectedToolOwner: live.selectedToolOwner,
  };
}

/** Only a live run may have content that hasn't yet reached history. A
 * settled run can contribute display metadata, never messages or changes. */
export function restoreCachedSession(
  board: WorkbenchState,
  messages: readonly MessageDto[],
  live: LiveRunningView,
): WorkbenchState {
  if (!sameCachedOwner(board, live)) return board;
  if (!board.busy) return restoreSettlement(board, settledReceipt(live));
  if (!live.busy && live.streamingTurnId === null) return board;
  const merged = mergeLiveTurns(messages, board.turns, live);
  return { ...overlayLiveSessionExtras(board, live), ...merged };
}
