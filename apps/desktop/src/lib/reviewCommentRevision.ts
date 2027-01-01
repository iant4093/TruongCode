import { historyKey } from './historyNamespace';
import { DRAFT_REVISION } from './draftRevision';

// WebKit can deliver a localStorage update to another tab *after* that tab
// acquires the writer's Web Lock. Gate the synchronous change on one shared
// IndexedDB read/write transaction. Store only the opaque revision. The
// localStorage envelope remains the only store of comments and file data.
export interface ReviewRevision {
  observed: string | undefined;
  advance: (revision: string | undefined) => void;
}

const STORE = 'revisions';
const KEY = 'current';

export function withReviewRevision(
  signal: AbortSignal, run: (revision: ReviewRevision) => void, scope: 'review' | 'source' | 'draft' = 'review',
): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal.aborted) return reject();
    const name = scope === 'draft' ? 'truongcode.composer.draft-revisions.v1' : 'truongcode.' + scope + '-comments';
    const request = indexedDB.open(historyKey(name), 1);
    const pattern = scope === 'draft' ? DRAFT_REVISION :
      scope === 'review' ? /^rc-[a-z0-9-]{1,64}$/i : /^sc-[a-f0-9]{32}$/;
    const cancel = () => reject();
    signal.addEventListener('abort', cancel, { once: true });
    const finished = (ok: boolean) => {
      signal.removeEventListener('abort', cancel);
      if (ok) resolve();
      else reject();
    };
    request.onupgradeneeded = () => request.result.createObjectStore(STORE);
    request.onerror = () => finished(false);
    request.onsuccess = () => {
      const db = request.result;
      try {
        if (signal.aborted) return;
        const tx = db.transaction(STORE, 'readwrite');
        tx.oncomplete = () => finished(true);
        tx.onabort = () => finished(false);
        const store = tx.objectStore(STORE);
        const read = store.get(KEY);
        read.onsuccess = () => {
          if (signal.aborted) return;
          // A successful save can close its editor before the IDB commit
          // event. Finish that transaction even if the editor is now gone.
          signal.removeEventListener('abort', cancel);
          const value: unknown = read.result;
          if (value !== undefined && (typeof value !== 'string' || !pattern.test(value))) {
            tx.abort();
            return;
          }
          // Never yield inside this callback. A crash or quota failure
          // between stores leaves a mismatch requiring explicit review.
          try {
            run({
              observed: value,
              advance: revision => {
                if (revision === undefined) store.delete(KEY);
                else store.put(revision, KEY);
              },
            });
          } catch { tx.abort(); }
        };
      } catch {
        finished(false);
      } finally {
        // close() lets an already-open transaction finish.
        db.close();
      }
    };
  });
}
