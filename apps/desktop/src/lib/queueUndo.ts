import type { QueueTarget } from '../contract';
import {
  clearQueuedPrompts, MAX_QUEUE_BUCKETS, NEW_THREAD_QUEUE_KEY, queueStorageKey,
  queuedDraftSeparator, removeQueuedPrompt, sameQueueTarget, type QueuedPrompt, type QueueStore,
} from './followups';

export const QUEUE_UNDO_MS = 8_000;

// Only after a valid Undo produced this exact snapshot but the write
// failed. The typed-row witness excludes imported, edited and generated
// text. A mixed removal must not offer a partial copy.
export function removedQueueText(restored: QueueStore, owner: QueueTarget, index: number, count: number) {
  if (owner.kind !== 'chat' || !Number.isSafeInteger(index) || index < 0 ||
      !Number.isSafeInteger(count) || count < 1) return;
  const rows = restored[queueStorageKey(owner.sessionId)]?.slice(index, index + count);
  if (rows?.length !== count) return;
  const parts: string[] = [];
  for (const row of rows) {
    const separator = queuedDraftSeparator(row);
    if (separator === undefined || row.inPlace || !sameQueueTarget(row.target, owner)) return;
    parts.push(row.text + separator);
  }
  return parts.join('\n\n');
}

function metadata(row: QueuedPrompt) {
  return JSON.stringify([row.target, row.overrides, row.inPlace, row.quotePreview,
    row.delivery, row.sending, row.recall, row.heldOnRestore]);
}

/**
 * Keep an exact removal for the lifetime of its single Undo button. Never use
 * the retry-at-head helper here. It changes order and can evict the tail.
 */
export function removeForUndo(store: QueueStore, owner: QueueTarget, id?: string, now = Date.now()) {
  const session = owner.kind === 'chat' ? owner.sessionId : null;
  const key = queueStorageKey(session);
  const rows = store[key];
  if (!rows?.length) return;
  const index = id === undefined ? 0 : rows.findIndex(row => row.id === id);
  if (index < 0) return;
  const next = id === undefined ? clearQueuedPrompts(store, session) : removeQueuedPrompt(store, session, id);
  const expected = next[key];
  // Retain the actual objects for typed provenance and quote previews. A
  // fresh array keeps stale pre-removal callbacks from becoming current.
  const before = rows.slice();
  const remaining = expected?.slice();
  const checks = before.map(row => {
    const { id, text, createdAt } = row;
    const details = metadata(row);
    return () => row.id === id && row.text === text && row.createdAt === createdAt && metadata(row) === details;
  });
  let available = true;
  return {
    key, index, next, count: before.length - (expected?.length ?? 0),
    restore(current: QueueStore, target: QueueTarget | undefined, time = Date.now()): QueueStore | undefined {
      if (!available) return;
      available = false;
      if (time < now || time - now >= QUEUE_UNDO_MS ||
          !sameQueueTarget(target, owner) || current[key] !== expected ||
          remaining?.length !== expected?.length || remaining?.some((row, i) => expected[i] !== row) ||
          !checks.every(valid => valid())) return;
      if (!expected && session && Object.keys(current).filter(bucket =>
        bucket !== NEW_THREAD_QUEUE_KEY).length >= MAX_QUEUE_BUCKETS) return;
      return { ...current, [key]: before };
    },
  };
}
