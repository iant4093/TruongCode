import type { QueueTarget } from '../contract';
import { MAX_DRAFT_LENGTH, publishNamedDraft, replaceSavedDraft, type DraftMap } from './drafts';
import {
  matchesSavedQueues, pauseForDraft, plainSteerText, queuedDraftSeparator, queueStorageKey,
  removeQueuedPrompt, replaceSavedQueues, sameQueueTarget, type QueuedPrompt, type QueueStore,
} from './followups';
import { ordinaryPrompt } from './promptHistory';
import {
  draftAt, replaceWorkspaceDrafts, withoutPending, type DraftBook, type WorkspaceDraftQueues,
} from './workspaceDrafts';

type StorageSlot = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;
type Moved = { text: string; queue: QueueStore } & ({ drafts: DraftMap } | { book: DraftBook });
type Refused = 'changed' | 'too-long' | 'review';

export function ordinaryDraft(text: string) {
  return text === '' || (plainSteerText(text.trim()) && !!ordinaryPrompt(text));
}

/** A project draft and its queue share one storage key. A saved chat uses
 * two keys. Pause first, then save and verify the new text before removing
 * a row. An interruption between writes can leave two copies, both parked. */
export function moveToDraft(
  owner: QueueTarget, item: QueuedPrompt, store: QueueStore, draft: string,
  book: DraftBook, links: WorkspaceDraftQueues, storage?: StorageSlot,
): Moved | Refused {
  const session = owner.kind === 'chat' ? owner.sessionId : null;
  const key = queueStorageKey(session);
  const rows = store[key];
  const separator = queuedDraftSeparator(item);
  if (separator === undefined || !ordinaryDraft(draft) || !rows?.includes(item) ||
      rows.some(row => row.sending || row.delivery || !sameQueueTarget(row.target, owner)) ||
      new Set(rows.map(row => row.id)).size !== rows.length) return 'changed';
  const text = draft + (draft && !draft.endsWith('\n') ? '\n' : '') + item.text + separator;
  if (text.length > MAX_DRAFT_LENGTH) return 'too-long';
  const queue = removeQueuedPrompt(store, session, item.id);
  if (owner.kind === 'draft') {
    const current = draftAt(book, owner.workspace);
    if ((current?.text ?? '') !== draft || links.project(current) !== rows) return 'changed';
    const next = links.patch(book, owner.workspace, { text, queue: queue.new, held: queue.new ? true : undefined },
      candidate => draftAt(candidate, owner.workspace)?.text === text &&
        replaceWorkspaceDrafts(book, candidate, owner.workspace, undefined, undefined, storage));
    return next === book ? 'changed' : { text, queue, book: next };
  }
  const previous = withoutPending(store);
  const reserved = { ...previous, [key]: rows.map(pauseForDraft) };
  if (queue[key]) queue[key] = reserved[key].filter(row => row.id !== item.id);
  const next = withoutPending(queue);
  const check = (value: string) => replaceSavedDraft(owner.sessionId, value, value, storage, owner);
  if (!matchesSavedQueues(previous, storage) || !check(draft)) return 'changed';
  if (!replaceSavedQueues(previous, reserved, storage)) {
    return matchesSavedQueues(previous, storage) ? 'changed' : 'review';
  }
  const rollback = publishNamedDraft(owner.sessionId, draft, text, storage, owner);
  if (!rollback) {
    return check(draft) && replaceSavedQueues(reserved, previous, storage) ? 'changed' : 'review';
  }
  if (check(text) && replaceSavedQueues(reserved, next, storage)) {
    const drafts = check(text);
    if (drafts) return { text, queue, drafts };
    // A concurrent editor replaced the draft. Restore only if the queue
    // still contains precisely our write. Never replace a competitor.
    replaceSavedQueues(next, reserved, storage);
    return 'review';
  }
  // A failed read-back is ambiguous. Remove the extra draft copy only
  // if the original row definitely still exists and the text is ours.
  return matchesSavedQueues(reserved, storage) && rollback(storage) &&
    replaceSavedQueues(reserved, previous, storage) ? 'changed' : 'review';
}
