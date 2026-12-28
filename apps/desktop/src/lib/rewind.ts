import type { SessionRewindPreview, WorkspaceSnapshot } from '../contract';
import type { TurnView } from './ledger';
import { turnAnchorMessageId, turnAssistantAnchorMessageId } from './messageHistory';
import { visibleWorkspacePath } from './visiblePath';
import { validAccessWorkspace } from './workspaceAccess';
import type { WorkbenchState } from './workbench';

export type RewindDisplay = {
  board: WorkbenchState;
  composerOwner: number;
  composerRevision: number;
  preferences: { activeTabId: string | null };
};

export type RewindTarget = {
  mode?: 'undo' | 'redo';
  keepFiles?: boolean;
  typedCommand?: boolean;
  sessionId: string;
  createdAt: number;
  workspace: string;
  messageId: string;
  tab: string | null;
  owner: number;
  revision: number;
  turns: readonly TurnView[];
  /** Last visible prompt and the saved observations following it. */
  precedingPrompt?: { number: number; reports: number };
  preparing?: boolean;
  preview?: SessionRewindPreview;
  expires?: number;
};

/** A context-menu anchor must still identify exactly one saved, visible
 * turn. Reusing an ID from a different tab or a restored chat is unsafe. */
export function rewindTarget(state: RewindDisplay, messageId: string): RewindTarget | null {
  const { board } = state;
  const chat = board.activeSession;
  if (!chat || !chat.id || chat.id !== board.activeSessionId || chat.parent_id !== null ||
      !Number.isSafeInteger(chat.created_at) || !messageId || !validAccessWorkspace(board.workspacePath)) return null;
  let found = false;
  for (const row of board.turns) {
    if (turnAnchorMessageId(row) !== messageId && turnAssistantAnchorMessageId(row) !== messageId) continue;
    if (found || row.steerPending) return null;
    found = true;
  }
  return !found ? null : {
    sessionId: chat.id, createdAt: chat.created_at, workspace: board.workspacePath, messageId,
    tab: state.preferences.activeTabId, owner: state.composerOwner, revision: state.composerRevision,
    turns: board.turns,
  };
}

export function ownsRewind(state: RewindDisplay, target: RewindTarget, committed = false): boolean {
  const { board } = state;
  const chat = board.activeSession;
  return target.owner === state.composerOwner && target.tab === state.preferences.activeTabId &&
    board.workspacePath === target.workspace && board.activeSessionId === target.sessionId &&
    chat?.id === target.sessionId && chat.created_at === target.createdAt && chat.parent_id === null &&
    (committed || (target.revision === state.composerRevision && board.turns === target.turns));
}

export function rewindSnapshotMatches(snapshot: WorkspaceSnapshot, target: RewindTarget): boolean {
  if (snapshot?.workspace_path !== target.workspace || snapshot.session?.id !== target.sessionId ||
      snapshot.session.created_at !== target.createdAt || snapshot.session.parent_id !== null ||
      !Array.isArray(snapshot.messages)) return false;
  let anchors = 0;
  for (const row of snapshot.messages) {
    if (row?.session_id !== target.sessionId || !row.id || typeof row.id !== 'string') return false;
    if (row.id === target.messageId) {
      if (row.role !== 'user' && row.role !== 'assistant') return false;
      anchors++;
    }
  }
  return anchors === (target.mode === 'redo' ? 1 : 0);
}

export function validRewindTicket(value: unknown): value is string {
  return typeof value === 'string' && value.length === 36 &&
    /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/.test(value) && !/^0+(?:-0+)+$/.test(value);
}

const actions = new Set(['restore', 'recreate', 'remove', 'absent']);

/** Never silently omit a path from the confirmation, even if other rows
 * were valid. Clone the bounded projection, ignoring any extra fields. */
export function rewindPreview(reply: SessionRewindPreview, workspace: string, keepFiles = false): SessionRewindPreview | null {
  if (!validRewindTicket(reply?.ticket) || !validAccessWorkspace(workspace) ||
      !Number.isSafeInteger(reply.removed_messages) || reply.removed_messages < 1 ||
      !Array.isArray(reply.files) || reply.files.length > 512 ||
      (keepFiles ? reply.keeps_files !== true || reply.files.length !== 0 : reply.keeps_files !== undefined)) return null;
  const encoder = new TextEncoder();
  const seen = new Set<string>();
  const files: SessionRewindPreview['files'] = [];
  const windows = /^(?:[A-Za-z]:|\/\/)/.test(workspace);
  let bytes = 0;
  for (const item of reply.files) {
    if (!item || !actions.has(item.action) || !visibleWorkspacePath(workspace, item.path)) return null;
    const key = windows ? item.path.toLowerCase() : item.path;
    bytes += encoder.encode(item.path).length;
    if (seen.has(key) || bytes > 64 * 1024) return null;
    seen.add(key);
    files.push({ path: item.path, action: item.action });
  }
  return { ticket: reply.ticket, removed_messages: reply.removed_messages, files,
    ...(keepFiles ? { keeps_files: true } : {}) };
}
