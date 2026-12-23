import type { RewindAction, TurnRedoPreview } from '../contract';
import { MAX_DRAFT_LENGTH } from './drafts';
import { plainSteerText } from './followups';
import { REWIND_BUSY_MESSAGE, REWIND_WORKSPACE_BUSY_MESSAGE } from './messageHistory';
import { draftTarget } from './requestDraft';
import { rewindPreview, type RewindDisplay, type RewindTarget } from './rewind';
import { isPrivateCommand, isPrivatePrefix } from './secretCommands';
import type { WorkbenchState } from './workbench';

/** Unlike a context menu choice, a command must never fall back to an
 * older prompt just because the newest one is still being saved. */
export function latestUndoMessage(board: WorkbenchState): string | null {
  if (!board.activeSession || board.activeSession.parent_id !== null ||
      board.activeSession.id !== board.activeSessionId || board.busy || board.cancelling) return null;
  for (let i = board.turns.length - 1; i >= 0; i--) {
    const row = board.turns[i];
    if (row.steerPending || row.status === 'streaming') return null;
    if (!row.request) continue;
    const { id, createdAt } = row.request;
    return id && id.trim() === id && Number.isSafeInteger(createdAt) ? id : null;
  }
  return null;
}

/** Keep the inverse projection and the owner, never the removed turns,
 * messages, or attachments. The visible request is for explicit reuse only. */
export type TurnRedo = Pick<RewindTarget, 'sessionId' | 'messageId' | 'createdAt' | 'workspace' | 'owner' | 'tab'> & {
  preview: NonNullable<RewindTarget['preview']>;
  request?: string;
};

const inverse: Record<RewindAction, RewindAction> = {
  restore: 'restore', recreate: 'remove', remove: 'recreate', absent: 'absent',
};

export function turnRedoReceipt(
  display: RewindDisplay, target: RewindTarget, redo: TurnRedoPreview,
): TurnRedo | null {
  const { sessionId, messageId, createdAt, workspace, owner, tab, preview } = target;
  if (target.mode !== 'undo' || !preview || !redo || redo.ticket === preview.ticket ||
      redo.restored_messages !== preview.removed_messages) return null;
  const review = rewindPreview({
    ticket: redo.ticket, removed_messages: redo.restored_messages, files: redo.files,
  }, workspace);
  if (!review || review.files.length !== preview.files.length) return null;
  const expected = new Map(preview.files.map(file => [file.path, inverse[file.action]]));
  if (review.files.some(file => expected.get(file.path) !== file.action)) return null;
  const receipt: TurnRedo = { sessionId, messageId, createdAt, workspace, owner, tab, preview: review };
  if (!ownsTurnRedo(display, receipt) || display.board.turns !== target.turns) return null;

  // Only a proved, ordinary user message selected directly in this transcript.
  // Never turn a response, command, steer, file body or clipped prompt into input.
  const row = target.turns.find(turn => turn.request?.id === messageId);
  const chat = display.board.activeSession;
  const request = row?.request;
  if (chat?.id === sessionId && chat.created_at === createdAt && request && !row.steerPending &&
      !request.steered && !request.images?.length && !request.attachments?.length &&
      request.text.length <= MAX_DRAFT_LENGTH && plainSteerText(request.text) &&
      !isPrivateCommand(request.text) && !isPrivatePrefix(request.text) &&
      draftTarget(request, chat, workspace)) receipt.request = request.text;
  return receipt;
}

export function ownsTurnRedo(state: RewindDisplay, redo: TurnRedo) {
  const { board } = state;
  return redo.tab === state.preferences.activeTabId && state.composerOwner === redo.owner &&
    board.workspacePath === redo.workspace && board.activeSessionId === redo.sessionId &&
    board.activeSession?.id === redo.sessionId && board.activeSession.created_at === redo.createdAt &&
    board.activeSession.parent_id === null;
}

/** The old anchor is no longer in the transcript. Bind a fresh review to
 * what is displayed now. Cancelling a review leaves the receipt available. */
export function turnRedoTarget(state: RewindDisplay, redo: TurnRedo): RewindTarget | null {
  if (!ownsTurnRedo(state, redo)) return null;
  const { sessionId, messageId, createdAt, workspace, owner, tab, preview } = redo;
  return {
    sessionId, messageId, createdAt, workspace, owner, tab, preview, mode: 'redo',
    revision: state.composerRevision, turns: state.board.turns,
  };
}

export function turnRetryAllowed(reason: unknown): boolean {
  return reason === REWIND_BUSY_MESSAGE || reason === REWIND_WORKSPACE_BUSY_MESSAGE ||
    reason === 'Close running terminals and jobs in this workspace before rewinding files.';
}
