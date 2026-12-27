import type { QueueTarget, SendPromptResult } from '../contract';
import {
  markPromptRecall, queueStorageKey, removeQueuedPrompt, replaceSavedQueues, saveQueueAppend,
  type FollowUpStorage, type QueuedPrompt, type QueueStore,
} from './followups';

/** A write to a different bucket must not overwrite another client's
 * reservation. Compare the full saved state, including the attempt IDs. */
export function writeSavedQueueChange(
  before: QueueStore, after: QueueStore, storage?: FollowUpStorage | null,
): boolean {
  const keys = Object.keys(before);
  const added = Object.keys(after).some(key => !Object.hasOwn(before, key));
  if (!added && keys.every(key => before[key] === after[key])) return true;
  // Adding a bucket can prune the oldest queue. Do not evict a delivery.
  if (added && keys.some(key => !after[key] && before[key].some(row => row.delivery))) return false;
  return keys.length === 0 ? saveQueueAppend(before, after, storage) : replaceSavedQueues(before, after, storage);
}

export function deliveryAttemptId() {
  try {
    return Array.from(crypto.getRandomValues(new Uint8Array(16)), byte => byte.toString(16).padStart(2, '0')).join('');
  } catch {
    return null;
  }
}

type Destination = Extract<QueueTarget, { kind: 'chat' }>;

export function acceptedDelivery(target: Destination, result: SendPromptResult) {
  return result?.session_id === target.sessionId &&
    (result.turn_id === undefined || (typeof result.turn_id === 'string' && !!result.turn_id.trim())) &&
    (result.created_workspace === undefined || result.created_workspace === target.workspace) &&
    (result.created_session_at === undefined || result.created_session_at === target.createdAt);
}

/** Keep the same item, position, and overrides until a single host call
 * settles. A recovered item has no automatic dispatch or steer authority.
 * A negative reply restores the exact original object and its live proofs. */
export function queueDelivery(store: QueueStore, item: QueuedPrompt, target: Destination) {
  const key = queueStorageKey(target.sessionId);
  const rows = store[key];
  const index = rows?.indexOf(item) ?? -1;
  if (index < 0 || rows.some(row => row.sending || (row !== item && row.id === item.id))) return;
  const attempt = deliveryAttemptId();
  if (!attempt) return;
  const destination = { ...target };
  const { target: _owner, recall: _stamp, ...content } = item;
  const pending: QueuedPrompt = { ...content, delivery: { attempt, destination }, sending: true };
  markPromptRecall(pending, item);
  const next = rows.slice();
  next[index] = pending;
  const details = (row: QueuedPrompt) =>
    JSON.stringify([row.target, row.overrides, row.delivery, row.recall, row.heldOnRestore]);
  const original = details(item);
  const sent = details(pending);
  const { id, text, createdAt } = item;
  return {
    pending, next: { ...store, [key]: next }, destination,
    settle(current: QueueStore, outcome: 'accepted' | 'rejected' | 'unconfirmed') {
      const live = current[key];
      const at = live?.indexOf(pending) ?? -1;
      if (at < 0 || !pending.sending || details(item) !== original || details(pending) !== sent ||
          [item, pending].some(row => row.id !== id || row.text !== text || row.createdAt !== createdAt) ||
          live.some(row => row !== pending && row.id === id)) return;
      if (outcome === 'accepted') return removeQueuedPrompt(current, destination.sessionId, id);
      const updated = live.slice();
      updated[at] = outcome === 'rejected' ? item : { ...pending, sending: undefined };
      // An immediate idle Alt+Enter may have submitted a newly appended
      // item ahead of an older queue. Keep its original retry priority
      // on an explicit rejection. An uncertain item never moves.
      if (outcome === 'rejected' && index > 0 && !item.delivery) updated.unshift(...updated.splice(at, 1));
      return { ...current, [key]: updated };
    },
  };
}
