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
//    when the user returns mid-turn or after a background finish
//    (`mergeLiveTurns`), never duplicating persisted messages.
//
// They are pure (no React, no Tauri) so Vitest can lock the behavior down.

import type {
  LspDiagnostic,
  MessageDto,
  TodoItem,
  TurnStopReason,
} from '../contract';
import type { LedgerBlock, NoticeKind, NoticeView, ToolStepView, TurnView } from './ledger';
import type { WorkbenchState } from './workbench';
import { sameProjectPath } from './projects';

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
  boardSessionIds: readonly string[];
  activeSessionId: string | null;
  overviewSessions?: readonly { id: string; workspace_path: string }[];
  hidden?: ReadonlyMap<string, { workspacePath: string }>;
}): string[] {
  const boardIds = new Set(options.boardSessionIds);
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
      if (part.type === 'compaction') summaries.add(part.summary);
    }
  }
  return summaries;
}

/** A live `TurnView`-shaped view of the hidden running session. */
export interface LiveRunningView {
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

/** Find the live turn that corresponds to one persisted turn. */
function matchLiveTurn(
  persisted: TurnView,
  liveTurns: readonly TurnView[],
  used: ReadonlySet<number>,
): number {
  for (let index = 0; index < liveTurns.length; index += 1) {
    if (!used.has(index) && liveTurns[index].id === persisted.id) return index;
  }
  const requestId = persisted.request?.id ?? null;
  if (requestId !== null) {
    for (let index = 0; index < liveTurns.length; index += 1) {
      if (!used.has(index) && liveTurns[index].request?.id === requestId) return index;
    }
  }
  // An optimistic send's request has no persisted id yet; match it by text and
  // steered flag against the earliest unused live turn (the persisted transcript
  // is authoritative for the real message id).
  if (persisted.request !== null) {
    const steered = persisted.request.steered === true;
    for (let index = 0; index < liveTurns.length; index += 1) {
      if (used.has(index)) continue;
      const liveRequest = liveTurns[index].request;
      if (
        liveRequest !== null &&
        liveRequest.id === null &&
        liveRequest.text === persisted.request.text &&
        (liveRequest.steered === true) === steered
      ) {
        return index;
      }
    }
  }
  return -1;
}

/**
 * Merge one persisted turn with its live counterpart:
 *  * persisted blocks/tools/request stay authoritative (real message ids,
 *    images, tool results), while live-only blocks (the in-flight assistant
 *    message that is not persisted yet) and live-only tools are appended;
 *  * live diff text, measured duration and tool status/notice/usage are
 *    overlaid onto persisted tools/turns (they are not persisted);
 *  * status and stop notices come from the live view so a background
 *    finish/cancel/error keeps its outcome when the user opens the session;
 *  * `steerPending` is preserved for optimistic steers that were not injected.
 */
function mergeTurn(
  persisted: TurnView,
  live: TurnView,
  persistedMessageIds: ReadonlySet<string>,
  persistedCompactions: ReadonlySet<string>,
  persistedToolCalls: ReadonlySet<string>,
): TurnView {
  let sequence = persisted.sequence;
  const blocks: LedgerBlock[] = [...persisted.blocks];
  for (const block of live.blocks) {
    if (block.kind === 'compaction') {
      if (persistedCompactions.has(block.summary)) continue;
      const seq = sequence;
      sequence += 1;
      blocks.push({ ...block, id: `compaction-extra-${seq}`, seq });
      continue;
    }
    if (persistedMessageIds.has(block.messageId)) continue;
    blocks.push({ ...block, seq: sequence });
    sequence += 1;
  }

  const liveTools = new Map(live.tools.map((tool) => [tool.callId, tool]));
  const tools: ToolStepView[] = persisted.tools.map((tool) => {
    const liveTool = liveTools.get(tool.callId);
    if (liveTool === undefined) return tool;
    return {
      ...tool,
      diff: liveTool.diff ?? tool.diff,
      durationMs: liveTool.durationMs ?? tool.durationMs,
      startedAt: liveTool.startedAt ?? tool.startedAt,
      finishedAt: liveTool.finishedAt ?? tool.finishedAt,
    };
  });
  for (const liveTool of live.tools) {
    if (persistedToolCalls.has(liveTool.callId)) continue;
    tools.push({ ...liveTool, seq: sequence });
    sequence += 1;
  }

  const merged: TurnView = {
    ...persisted,
    request: persisted.request ?? live.request,
    blocks,
    tools,
    notices: live.notices.length > 0 ? [...live.notices] : [...persisted.notices],
    usage: live.usage,
    steps: Math.max(persisted.steps, live.steps),
    status: live.status,
    startedAt: persisted.startedAt ?? live.startedAt,
    finishedAt: live.finishedAt ?? persisted.finishedAt,
    sequence,
  };
  if (live.steerPending === true) merged.steerPending = true;
  return merged;
}

/**
 * Reconcile the persisted transcript of a session with the live view cached
 * while its turn ran hidden.
 *
 * Used when returning to the running session (mid-turn or after the turn
 * finished while the user was elsewhere). The persisted messages are the
 * source of truth (so nothing is duplicated and every message carries its real
 * id); the live view contributes the in-flight assistant blocks/tools that are
 * not persisted yet plus status, stop notices, diffs and durations.
 *
 * When `live` is `null` (for example after an app reload where no cache
 * exists) the persisted turns are returned unchanged.
 */
export function mergeLiveTurns(
  persistedMessages: readonly MessageDto[],
  persistedTurns: readonly TurnView[],
  live: Pick<LiveRunningView, 'turns' | 'streamingTurnId'> | null,
): MergedLiveTranscript {
  if (live === null) {
    return { turns: [...persistedTurns], streamingTurnId: null };
  }
  const persistedMessageIds = messageIdsOf(persistedMessages);
  const persistedCompactions = compactionSummariesOf(persistedMessages);
  const persistedToolCalls = new Set<string>();
  for (const turn of persistedTurns) {
    for (const tool of turn.tools) persistedToolCalls.add(tool.callId);
  }

  const usedLive = new Set<number>();
  const idMap = new Map<string, string>();
  const turns: TurnView[] = [];

  for (const persisted of persistedTurns) {
    const liveIndex = matchLiveTurn(persisted, live.turns, usedLive);
    if (liveIndex < 0) {
      turns.push(persisted);
      continue;
    }
    usedLive.add(liveIndex);
    const liveTurn = live.turns[liveIndex];
    idMap.set(liveTurn.id, persisted.id);
    turns.push(
      mergeTurn(
        persisted,
        liveTurn,
        persistedMessageIds,
        persistedCompactions,
        persistedToolCalls,
      ),
    );
  }

  // Live-only turns: optimistic steers that were not injected/persisted yet
  // (or an optimistic request the persisted transcript does not contain).
  for (let index = 0; index < live.turns.length; index += 1) {
    if (usedLive.has(index)) continue;
    const liveTurn = live.turns[index];
    idMap.set(liveTurn.id, liveTurn.id);
    turns.push(liveTurn);
  }

  let streamingTurnId: string | null = null;
  if (live.streamingTurnId !== null) {
    streamingTurnId =
      idMap.get(live.streamingTurnId) ??
      (turns.length > 0 ? turns[turns.length - 1].id : null);
  }
  if (streamingTurnId === null) {
    const streaming = turns.filter((turn) => turn.status === 'streaming');
    const last = streaming[streaming.length - 1];
    if (last !== undefined) streamingTurnId = last.id;
  }

  return { turns, streamingTurnId };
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
  return {
    ...board,
    todos: [...live.todos],
    diagnostics: { ...live.diagnostics },
    alerts: [...live.alerts],
    ledgerNotices: [...live.ledgerNotices],
    selectedToolCallId: live.selectedToolCallId,
  };
}
