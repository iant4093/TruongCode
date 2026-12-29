import type { QueuedFileRequest, SendPromptResult } from '../contract';
import { attachmentInputs } from './attachments';
import { attachmentPrompt } from './attachmentMentions';
import { displayedQueueTarget } from './followups';
import { reviewMedia, stagedMedia } from './inputMedia';
import { isPrivateCommand } from './secretCommands';
import { receivedTurnId } from './pendingStop';
import type { UnsentMessage } from './sendRecovery';
import { activeSteer, sameSteerTurn, type ActiveSteer } from './steering';
import type { WorkbenchState } from './workbench';

/** Window only. Files always stay in the user's held row until acknowledged.
 * No serialized text-queue entry can recreate this permission or its payload. */
export interface QueuedFiles {
  readonly held: UnsentMessage;
  readonly route: ActiveSteer;
  readonly tab: string | null;
  readonly phase: 'waiting' | 'ready' | 'sending';
}

type Tray = Pick<UnsentMessage, 'draft' | 'pendingAttachments' | 'quotes'>;

/** Side effects, changed billing and recording consent belong to a direct
 * submission. Offer manual hold for those drafts instead. */
export function eligibleFileTray(board: WorkbenchState, row: Tray): boolean {
  if (!row.pendingAttachments.length || row.quotes.length ||
      /^\s*[/!]/u.test(row.draft) || isPrivateCommand(row.draft)) return false;
  const files = stagedMedia(row.pendingAttachments);
  const review = reviewMedia(board, files);
  return !files.recordings?.length && !review.blocked && !review.warning;
}

export interface FileQueueOwner {
  board: WorkbenchState;
  composerOwner: number;
  preferences: { activeTabId: string | null };
  rejected: readonly UnsentMessage[];
}

function ownsFiles(state: FileQueueOwner, item: QueuedFiles): boolean {
  const { held, route, tab } = item;
  const { board } = state;
  const target = displayedQueueTarget(board);
  return state.rejected.includes(held) && tab === state.preferences.activeTabId &&
    !board.cancelling && state.composerOwner === held.composerOwner &&
    target?.kind === 'chat' && target.workspace === held.workspacePath &&
    target.sessionId === held.activeSessionId && target.createdAt === held.sessionCreatedAt &&
    target.workspace === route.turn.workspace_path && target.sessionId === route.turn.session_id &&
    target.createdAt === route.turn.created_at && board.mode === route.mode &&
    board.agent === route.agent && board.modelId === route.model;
}

export function keepFileQueue(state: FileQueueOwner, item: QueuedFiles): boolean {
  if (item.phase === 'sending') return state.rejected.includes(item.held);
  if (!ownsFiles(state, item)) return false;
  if (item.phase === 'waiting') return sameSteerTurn(activeSteer(state.board), item.route);
  // A resync can still report the retiring turn as busy for one snapshot.
  return state.board.busy ? sameSteerTurn(activeSteer(state.board), item.route) :
    !state.board.steering && !state.board.runningSessionIds.includes(item.route.turn.session_id);
}

export function queueFiles(
  state: FileQueueOwner, held: UnsentMessage, route: ActiveSteer,
): QueuedFiles | undefined {
  if (!receivedTurnId(route.turn.turn_id) || !held.heldForReview ||
      !eligibleFileTray(state.board, held)) return;
  const item: QueuedFiles = { held, route, phase: 'waiting', tab: state.preferences.activeTabId };
  return keepFileQueue(state, item) ? item : undefined;
}

/** Called against the previous board, before reducing turn_finished. Children
 * and other sessions do not advance the queue or manufacture a new owner. */
export function finishFileTurn(
  state: FileQueueOwner, item: QueuedFiles | undefined, session: string, completed: boolean,
): QueuedFiles | undefined {
  if (!item || item.phase === 'sending' || item.route.turn.session_id !== session) return item;
  if (!completed || item.phase !== 'waiting' || !keepFileQueue(state, item)) return;
  return { ...item, phase: 'ready' };
}

export function fileQueueRequest(state: FileQueueOwner, item: QueuedFiles): QueuedFileRequest | undefined {
  if (item.phase !== 'ready' || state.board.busy || !keepFileQueue(state, item) ||
      !eligibleFileTray(state.board, item.held)) return;
  const { draft, pendingAttachments } = item.held;
  const { agent, mode, model, turn } = item.route;
  return {
    session_id: turn.session_id, created_at: turn.created_at, workspace_path: turn.workspace_path,
    turn_id: turn.turn_id, agent, mode, model,
    prompt: attachmentPrompt(draft, pendingAttachments),
    attachments: attachmentInputs(pendingAttachments),
  };
}

/** An unconfirmed send is never eligible for an automatic retry. */
export function fileQueueAccepted(item: QueuedFiles, result: SendPromptResult): boolean {
  return item.phase === 'sending' && result?.session_id === item.route.turn.session_id &&
    result.created_session_at === undefined && result.created_workspace === undefined &&
    receivedTurnId(result.turn_id) &&
    result.turn_id !== item.route.turn.turn_id;
}
