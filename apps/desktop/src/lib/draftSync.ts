import {
  DRAFTS_STORAGE_KEY, MAX_DRAFT_ENTRIES, MAX_DRAFT_LENGTH, claimActiveRemoval, claimRetainedRemoval,
  draftForSessionId, draftRecord, publishDraftTransfer, publishNamedDraft, saveNamedDraft, type ActiveRemoval,
  type ComposerStorage, type DraftMap, type DraftOwner, type DraftOwners, type DraftTransfer,
  type RetainedDraft, type RetainedRemoval,
} from './drafts';
import { isPrivateCommand } from './secretCommands';
import { sameQueueTarget } from './queueTarget';
import { withReviewRevision, type ReviewRevision } from './reviewCommentRevision';

export type DraftStorage = ComposerStorage & Pick<Storage, 'removeItem'>;
export type DraftResult<T> =
  | { ok: true; value: T }
  | { ok: false; reason: 'unavailable' | 'cancelled' | 'revision' };

interface Options {
  storage?: DraftStorage | null;
  signal?: AbortSignal;
  transaction?: typeof withReviewRevision;
}

interface Published {
  previous?: string;
  revision: string;
  wire: string;
}

async function transaction(
  options: Options, run: (revision: ReviewRevision) => void, repairing = false,
) {
  const controller = new AbortController();
  const signal = repairing ? undefined : options.signal;
  if (signal?.aborted) return;
  const cancel = () => controller.abort();
  signal?.addEventListener('abort', cancel, { once: true });
  const timer = setTimeout(cancel, 3000);
  try {
    await (options.transaction ?? withReviewRevision)(controller.signal, revision => {
      if (!controller.signal.aborted) run(revision);
    }, 'draft');
  } finally {
    clearTimeout(timer);
    signal?.removeEventListener('abort', cancel);
  }
}

/** An aborted metadata commit can follow a completed localStorage write.
 * Only finish our own exact publication. Never repeat the editor action,
 * infer a missing generation or install text from another window. */
async function finishPublication(options: Options, storage: DraftStorage, last: Published) {
  let verified = false;
  try {
    await transaction(options, current => {
      if (storage.getItem(DRAFTS_STORAGE_KEY) !== last.wire) return;
      if (current.observed === last.previous) current.advance(last.revision);
      else if (current.observed !== last.revision) return;
      verified = true;
    }, true);
    return verified;
  } catch {
    return false;
  }
}

/** Acquire one history's revision before touching a named draft. The
 * callback must recheck its editor and perform the complete mutation
 * synchronously. No transaction or writable receipt survives the callback. */
export async function writeNamedDraft<T>(
  run: (storage: DraftStorage) => T, options: Options = {},
): Promise<DraftResult<T>> {
  const state: { result?: DraftResult<T>; last?: Published } = {};
  let storage: DraftStorage | null = null;
  try {
    const source = options.storage === undefined ? window.localStorage : options.storage;
    if (!source) return { ok: false, reason: 'unavailable' };
    storage = source;
    for (let attempt = 0; attempt < 2; attempt++) {
      let lag = false;
      await transaction(options, revision => {
        const wire = source.getItem(DRAFTS_STORAGE_KEY);
        const record = draftRecord(wire);
        if (!record) return;
        if (record.revision !== revision.observed) {
          lag = true;
          return;
        }
        let active = true;
        const current = () => {
          if (!active) throw new Error('Draft transaction finished');
          return source;
        };
        const driver: DraftStorage = {
          getItem: key => current().getItem(key),
          setItem: (key, value) => current().setItem(key, value),
          removeItem: key => current().removeItem(key),
          draftReceipt: {
            matches: raw => active && raw === (state.last?.wire ?? wire),
            written: (raw, next) => {
              if (!active) return;
              state.last = { previous: revision.observed, revision: next, wire: raw };
            },
          },
        };
        try {
          const value = run(driver);
          if (value instanceof Promise) throw new Error('Draft changes must be synchronous');
          if (state.last && source.getItem(DRAFTS_STORAGE_KEY) !== state.last.wire) {
            throw new Error('Draft changed during the transaction');
          }
          state.result = { ok: true, value };
          if (state.last) revision.advance(state.last.revision);
        } finally {
          active = false;
        }
      });
      if (state.result) return state.result;
      if (options.signal?.aborted) return { ok: false, reason: 'cancelled' };
      if (!lag) return { ok: false, reason: 'unavailable' };
      // A renderer may still have an old localStorage snapshot when IDB
      // grants the transaction. Retry only before the caller has run.
      if (!attempt) await new Promise(resolve => setTimeout(resolve, 8));
    }
    return { ok: false, reason: 'revision' };
  } catch {
    if (state.last && storage) {
      if (await finishPublication(options, storage, state.last) && state.result) return state.result;
      return { ok: false, reason: 'revision' };
    }
    return { ok: false, reason: options.signal?.aborted ? 'cancelled' : 'unavailable' };
  }
}

function sameOwner(a?: DraftOwner, b?: DraftOwner) {
  return a === b || sameQueueTarget(a, b);
}

interface Job {
  start: (done: () => void) => void;
  typing?: { id: string; text: string; owner?: DraftOwner };
}

/** Serialize this window's intents before contending with other windows.
 * Only adjacent keystrokes in the same chat may replace a waiting write.
 * An action, clear or migration always separates two typing runs. */
export class DraftWrites {
  private waiting: Job[] = [];
  private unsaved = new Map<string, { expected: string; owner?: DraftOwner; retryText?: string }>();
  private idle?: Promise<void>;
  private finish?: () => void;

  get pending() { return this.idle; }

  unsavedFor(id: string) { return this.unsaved.has(id); }

  canRetryNew(draft: RetainedDraft) {
    const prior = this.unsaved.get(draft.owner.sessionId);
    return prior?.expected === '' && prior.retryText === draft.text && sameQueueTarget(prior.owner, draft.owner);
  }

  forget(id: string) { this.unsaved.delete(id); }

  private next = (): void => {
    const job = this.waiting.shift();
    if (job) return job.start(this.next);
    this.finish?.();
    this.finish = this.idle = undefined;
  };

  run<T>(
    change: (storage: DraftStorage) => T, complete: (result: DraftResult<T>) => void,
    typing?: Job['typing'], priority = false,
  ) {
    if (!priority && this.waiting.length >= MAX_DRAFT_ENTRIES * 2) {
      complete({ ok: false, reason: 'unavailable' });
      return;
    }
    const job: Job = {
      typing,
      start: done => {
        const settle = (result: DraftResult<T>) => {
          try { complete(result); } finally { done(); }
        };
        let value: T;
        try {
          if (typeof indexedDB !== 'undefined' || typeof navigator.locks?.request === 'function') {
            void writeNamedDraft(change).then(settle);
            return;
          }
          // Environments without either coordination API can still use an
          // unrevised legacy store. Revised records reject bare mutations.
          value = change(window.localStorage);
        } catch {
          return settle({ ok: false, reason: 'unavailable' });
        }
        settle({ ok: true, value });
      },
    };
    if (priority) this.waiting.unshift(job);
    else this.waiting.push(job);
    if (!this.idle) {
      this.idle = new Promise(resolve => { this.finish = resolve; });
      this.next();
    }
  }

  edit(
    id: string, text: string, before: DraftMap, created: boolean, warn: () => void,
    owner?: DraftOwner, knownOwners?: DraftOwners, recovered?: () => void,
  ) {
    const last = this.waiting.at(-1)?.typing;
    if (last?.id === id && text && !created && sameOwner(last.owner, owner) &&
        last.text === draftForSessionId(before, id)) {
      last.text = text;
      return;
    }
    const edit = { id, text, owner };
    const expected = () => {
      if (created) return '';
      const prior = this.unsaved.get(id);
      return prior && sameOwner(prior.owner, owner) ? prior.expected : draftForSessionId(before, id);
    };
    // The map read at startup is not consent to prune any other chat.
    // Supply no authorized evictions, even when the oldest owner matches.
    this.run(storage => saveNamedDraft(id, expected(), edit.text, {}, storage, owner, knownOwners), result => {
      if (result.ok && result.value) {
        if (this.unsaved.delete(id)) recovered?.();
        return;
      }
      const prior = this.unsaved.get(id);
      const original = expected();
      if (!prior && this.unsaved.size >= MAX_DRAFT_ENTRIES) this.unsaved.delete(this.unsaved.keys().next().value!);
      const retryText = !original && owner && edit.text && edit.text.length <= MAX_DRAFT_LENGTH &&
        !isPrivateCommand(edit.text) ? edit.text : undefined;
      this.unsaved.set(id, { expected: original, owner, retryText });
      if (created || !prior || !sameOwner(prior.owner, owner)) warn();
    }, text && !created ? edit : undefined);
  }

  /** A strict replacement may consume live attachments or approval. Check
   * both at admission and after the durable receipt. If the owner left in
   * between, undo only this exact publication ahead of subsequent edits. */
  replace(
    id: string, expected: string, text: string, current: (written: boolean) => boolean,
    complete: (saved: boolean) => void, owner?: DraftOwner,
  ) {
    this.publish(id, current, complete, storage => publishNamedDraft(id, expected, text, storage, owner), text !== expected);
  }

  transfer(action: DraftTransfer, current: (written: boolean) => boolean, complete: (saved: boolean) => void) {
    const reviewed: DraftTransfer = {
      reviewedVersions: action.reviewedVersions?.map(item => ({ ...item, owner: { ...item.owner } })),
      kind: action.kind, chat: { ...action.chat }, draft: { ...action.draft, owner: { ...action.draft.owner } },
    };
    const id = reviewed.chat.sessionId;
    this.publish(id, current, complete,
      storage => this.unsavedFor(id) ? null : publishDraftTransfer(reviewed, storage), true);
  }

  removeRetained(removal: RetainedRemoval, current: (written: boolean) => boolean, complete: (saved: boolean) => void) {
    const write = claimRetainedRemoval(removal);
    if (!write) return complete(false);
    // This action has no active editor. Preserve every unsaved marker,
    // including a replacement with the very same chat ID.
    this.publish(null, current, complete, write, true);
  }

  removeActive(removal: ActiveRemoval, current: (written: boolean) => boolean, complete: (saved: boolean) => void) {
    const write = claimActiveRemoval(removal);
    if (!write) return complete(false);
    const { id, retry } = removal;
    const valid = (written: boolean) =>
      !this.unsavedFor(id) && (!retry || this.canRetryNew(retry)) && current(written);
    this.publish(retry?.owner.sessionId ?? null, valid, complete, write, true);
  }

  private publish(
    id: string | null, current: (written: boolean) => boolean, complete: (saved: boolean) => void,
    write: (storage: DraftStorage) => ((storage: DraftStorage) => boolean) | null, changed: boolean,
  ) {
    this.run(storage => {
      if (!current(false)) return null;
      const rollback = write(storage);
      return rollback && { wire: storage.getItem(DRAFTS_STORAGE_KEY), rollback };
    }, result => {
      if (!result.ok || !result.value) return complete(false);
      const { wire, rollback } = result.value;
      try {
        if (window.localStorage.getItem(DRAFTS_STORAGE_KEY) !== wire) return complete(false);
      } catch {
        return complete(false);
      }
      if (current(true)) {
        if (id !== null) this.forget(id);
        return complete(true);
      }
      if (!changed) return complete(false);
      this.run(storage => storage.getItem(DRAFTS_STORAGE_KEY) === wire &&
        rollback(storage), () => complete(false), undefined, true);
    });
  }
}
