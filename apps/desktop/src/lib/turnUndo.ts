import type { RewindAction, TurnRedoPreview } from '../contract';
import { MAX_DRAFT_LENGTH } from './drafts';
import { plainSteerText } from './followups';
import { savedTurnRequest } from './ledger';
import { REWIND_BUSY_MESSAGE, REWIND_WORKSPACE_BUSY_MESSAGE } from './messageHistory';
import { draftTarget } from './requestDraft';
import { rewindPreview, type RewindDisplay, type RewindTarget } from './rewind';
import { isPrivateCommand, isPrivatePrefix } from './secretCommands';
import type { WorkbenchState } from './workbench';

/** Match the visible prompt navigator. Observations are display rows,
 * never anchors or inputs. Only cross a contiguous, verified saved tail
 * and tell the user exactly which prompt their confirmation will remove. */
export function latestUndoChoice(board: WorkbenchState): Pick<RewindTarget, 'messageId' | 'precedingPrompt'> | null {
  const chat = board.activeSession;
  if (!chat?.id || chat.parent_id !== null || chat.id !== board.activeSessionId || board.busy ||
      board.cancelling || !Number.isSafeInteger(chat.created_at) ||
      board.sessions.some(row => row.id === chat.id &&
        (row.parent_id !== null || row.created_at !== chat.created_at))) return null;
  let reports: Set<string> | undefined;
  for (let i = board.turns.length - 1; i >= 0; i--) {
    const row = board.turns[i];
    if (row.steerPending || row.status === 'streaming') return null;
    const request = savedTurnRequest(row, chat.id);
    const id = request?.id;
    if (!id || id.trim() !== id || reports?.has(id)) return null;
    if (request.report) {
      (reports ??= new Set()).add(id);
      continue;
    }
    if (!request.images?.length && !request.attachments?.length &&
        (typeof request.text !== 'string' || !/[^\s\u0085]/.test(request.text))) return null;
    if (!reports) return { messageId: id };
    // Count just the rows numbered by promptRows, without materializing
    // their labels or retaining any prompt, file or observation text.
    let number = 1;
    for (let j = 0; j < i; j++) {
      const earlier = board.turns[j];
      if (earlier.steerPending || earlier.status === 'streaming') return null;
      if (!earlier.request) continue;
      if (!earlier.request.id || earlier.request.id === id || reports.has(earlier.request.id)) return null;
      if (!earlier.request.report) number++;
    }
    return { messageId: id, precedingPrompt: { number, reports: reports.size } };
  }
  return null;
}

export function latestUndoMessage(board: WorkbenchState): string | null {
  return latestUndoChoice(board)?.messageId ?? null;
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
      !!target.keepFiles !== !!preview.keeps_files ||
      redo.restored_messages !== preview.removed_messages) return null;
  const review = rewindPreview({
    ticket: redo.ticket, removed_messages: redo.restored_messages, files: redo.files,
    keeps_files: redo.keeps_files,
  }, workspace, target.keepFiles);
  if (!review || review.files.length !== preview.files.length) return null;
  const expected = new Map(preview.files.map(file => [file.path, inverse[file.action]]));
  if (review.files.some(file => expected.get(file.path) !== file.action)) return null;
  const receipt: TurnRedo = { sessionId, messageId, createdAt, workspace, owner, tab, preview: review };
  if (!ownsTurnRedo(display, receipt) || display.board.turns !== target.turns) return null;
  const request = turnUndoRequest(display, target);
  if (request) receipt.request = request.text;
  else if (target.keepFiles) return null;
  return receipt;
}

export function turnUndoRequest(display: RewindDisplay, target: RewindTarget) {
  // Only a proved, ordinary user message selected directly in this transcript.
  // Never turn a response, command, steer, file body or clipped prompt into input.
  const { messageId, sessionId, workspace, createdAt } = target;
  if (display.board.turns !== target.turns) return;
  const row = target.turns.find(turn => turn.request?.id === messageId);
  const chat = display.board.activeSession;
  const request = row?.request;
  if (chat?.id === sessionId && chat.created_at === createdAt && request && !row.steerPending &&
      !request.steered && !request.images?.length && !request.attachments?.length &&
      request.text.length <= MAX_DRAFT_LENGTH && plainSteerText(request.text) &&
      !isPrivateCommand(request.text) && !isPrivatePrefix(request.text)) {
    const proof = draftTarget(request, chat, workspace);
    if (proof) return { text: request.text, messageCreatedAt: proof.message_created_at };
  }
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
    ...(preview.keeps_files ? { keepFiles: true } : {}),
    revision: state.composerRevision, turns: state.board.turns,
  };
}

export function turnRetryAllowed(reason: unknown): boolean {
  return reason === REWIND_BUSY_MESSAGE || reason === REWIND_WORKSPACE_BUSY_MESSAGE ||
    reason === 'Close running terminals and jobs in this workspace before rewinding files.';
}
