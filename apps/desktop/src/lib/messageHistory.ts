// T36: pure helpers and copy for the transcript's message history actions
// (Fork from here / Rewind to here…). No React/DOM/Tauri here so the labels,
// confirm copy, busy refusals and turn-anchor resolution are unit-testable.

import type { TurnView } from './ledger';

/** Copy for the destructive rewind confirmation (short, explicit, accessible). */
export const REWIND_CONFIRM = {
  heading: 'Rewind to this message?',
  body: 'This turn and all later messages will be removed.',
  footnote:
    'Only the files listed here will change. Any current edits in those files may be lost. This cannot be undone.',
  confirm: 'Rewind',
  cancel: 'Cancel',
  busy: 'Turn is running. Stop it first, then rewind.',
} as const;

/** The backend's exact busy refusals (mirrored so the UI can explain them early). */
export const FORK_BUSY_MESSAGE = 'Turn is running. Stop it first, then fork.';
export const REWIND_BUSY_MESSAGE = 'Turn is running. Stop it first, then rewind.';
/**
 * T78: rewind restores workspace files, so it is also refused while another
 * session's turn runs in the same workspace (the displayed session may be
 * idle). Mirrors the host's exact error.
 */
export const REWIND_WORKSPACE_BUSY_MESSAGE =
  'A turn is running in this workspace. Stop it first, then rewind.';

/** Short success toasts for the two message history actions. */
export const FORKED_TOAST = 'Forked session.';
export const REWOUND_TOAST = 'Rewound to this message.';

/**
 * The persisted message id that anchors a turn's history actions.
 *
 * For a normal turn this is the user request message (`turn.request.id`). A
 * request-less turn (a leading assistant/tool run) falls back to the first
 * ledger block's or tool's owning assistant message. Optimistic/streaming
 * turns without a persisted id return `null`, which disables the history
 * entries in the context menu until the transcript resync persists them.
 */
export function turnAnchorMessageId(
  turn: Pick<TurnView, 'request' | 'blocks' | 'tools'>,
): string | null {
  const requestId = turn.request?.report ? null : turn.request?.id;
  if (typeof requestId === 'string' && requestId.length > 0) return requestId;
  for (const block of turn.blocks) {
    if (block.kind === 'compaction') continue;
    if (block.messageId.length > 0) return block.messageId;
  }
  for (const tool of turn.tools) {
    if (typeof tool.messageId === 'string' && tool.messageId.length > 0) return tool.messageId;
  }
  return null;
}

/**
 * The persisted message id that anchors history actions triggered from the
 * assistant side of a turn: the last assistant message that produced visible
 * content/tool rows (falling back to the request anchor). The backend resolves
 * either anchor to the same turn boundary, so picking the user bubble or the
 * assistant reply of one turn gives the same fork prefix / rewind span.
 */
export function turnAssistantAnchorMessageId(
  turn: Pick<TurnView, 'request' | 'blocks' | 'tools'>,
): string | null {
  for (let index = turn.blocks.length - 1; index >= 0; index -= 1) {
    const block = turn.blocks[index];
    if (block.kind === 'compaction') continue;
    if (block.messageId.length > 0) return block.messageId;
  }
  for (let index = turn.tools.length - 1; index >= 0; index -= 1) {
    const messageId = turn.tools[index].messageId;
    if (typeof messageId === 'string' && messageId.length > 0) return messageId;
  }
  return turnAnchorMessageId(turn);
}

/** Whether a rewind confirm can run now (gate for the modal's Confirm button). */
export function rewindBlocked(options: {
  busy: boolean;
  cancelling: boolean;
  resyncing: boolean;
  pendingSession: boolean;
  permissionPending: boolean;
}): boolean {
  return (
    options.busy ||
    options.cancelling ||
    options.resyncing ||
    options.pendingSession ||
    options.permissionPending
  );
}

export const REWIND_CHANGED = 'The chat, files or permissions changed. Review the rewind again.';
export const REWIND_QUEUE = 'Finish or clear this chat’s queued follow-ups before rewinding.';
export const REWIND_RECOVERY =
  'Some files could not be restored. Keep the recovery folder in the workspace and check the files before trying again.';

const rewindErrors = new Set([
  REWIND_CHANGED, REWIND_BUSY_MESSAGE, REWIND_WORKSPACE_BUSY_MESSAGE, REWIND_RECOVERY,
  'This selection is too large for Undo. Choose fewer turns and try again.',
  'Could not restore the workspace snapshot; the transcript was not changed.',
  'Close running terminals and jobs in this workspace before rewinding files.',
  'Rewind is unavailable for one or more protected files.',
]);

/** Storage and IPC errors may contain private paths or message content. */
export function rewindFailureMessage(reason: unknown): string {
  if (reason === 'snapshot restore failed') return 'Could not rewind: snapshot restore failed';
  return typeof reason === 'string' && rewindErrors.has(reason) ? reason : 'Could not rewind.';
}

/** Error copy for a failed fork-from-here. */
export function forkFailureMessage(reason: string): string {
  const trimmed = reason.trim();
  return trimmed.length > 0
    ? `Could not fork from this message: ${trimmed}`
    : 'Could not fork from this message.';
}
