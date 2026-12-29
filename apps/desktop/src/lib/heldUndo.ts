import { originalHeldTray } from './parkedAttachments';
import { isHeldQuote } from './parkedQuotes';
import { QUEUE_UNDO_MS } from './queueUndo';
import { keepRejectedDraft, recoveryFull, type UnsentMessage } from './sendRecovery';

/** Keep one discarded manual row only while its exact remaining list is
 * current. Reuse the original assets and proofs, never a delivery action.
 * A fresh list on Undo keeps pre-discard callbacks retired. */
export function removeHeldForUndo(rows: readonly UnsentMessage[], row: UnsentMessage, now = Date.now()) {
  const index = rows.indexOf(row);
  if (index < 0 || !Object.isFrozen(row) || !originalHeldTray(row) || !row.activeSessionId ||
      !row.sessionCreatedAt || !row.quotes.every(isHeldQuote) || !keepRejectedDraft(row) ||
      new Set(rows.map(item => item.sequence)).size !== rows.length) return;
  const next = rows.filter(item => item !== row);
  if (recoveryFull(next, row)) return;
  Object.freeze(next);
  let live = true;
  return {
    next, row,
    restore(current: readonly UnsentMessage[], time = Date.now()): UnsentMessage[] | undefined {
      if (!live) return;
      live = false;
      if (current !== next || !Number.isSafeInteger(now) || !Number.isSafeInteger(time) ||
          time < now || time - now >= QUEUE_UNDO_MS || recoveryFull(current, row)) return;
      return [...current.slice(0, index), row, ...current.slice(index)];
    },
  };
}

export type HeldUndo = NonNullable<ReturnType<typeof removeHeldForUndo>>;
