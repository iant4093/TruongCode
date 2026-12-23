import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { withReviewRevision, type ReviewRevision } from './reviewCommentRevision';
import { MAX_REVIEW_COMMENTS } from './reviewComments';
import {
  LEGACY_SOURCE_COMMENTS_KEY as LEGACY, SOURCE_COMMENTS_KEY as KEY,
  encodeSourceComments, readSourceRecord, sourceCommentId, type StoredSourceComment,
} from './sourceComments';

type Row = StoredSourceComment;
type Mismatch = { observed?: string; revision?: string };
type Write = { notes: Row[] } | { error: string; mismatch?: Mismatch };

export const CHANGED_SOURCE_COMMENT = 'This comment changed in another window. Keep a copy of your edits, then cancel and review the saved comments.';
const CONFLICT = 'File comments changed in another window. Review the saved comments and try again.';
const UNREADABLE = 'This device has unreadable or incompatible file comments. The original data was kept.';
const STORAGE = 'Could not save file comments on this device. Check available storage and try again.';
const BUSY = 'File comment storage is busy. Try again.';
const REVISION = 'File comments are out of sync. Review the saved comments before using this device’s copy.';

function equal(a?: Row, b?: Row) {
  return a === b || (!!a && !!b && a.id === b.id && a.workspace === b.workspace &&
    a.session === b.session && a.path === b.path && a.first === b.first && a.last === b.last &&
    a.fingerprint === b.fingerprint && a.body === b.body);
}

function same(a: Row[], b: Row[]) {
  return a.length === b.length && a.every((row, i) => equal(row, b[i]));
}

function named(rows: Row[]) { return rows.filter(row => row.session !== null); }
function drafts(rows: Row[]) { return rows.filter(row => row.session === null); }
function byId(rows: Row[]) { return new Map(rows.map(row => [row.id, row])); }

/** Send just the intended delta. In particular, naming a draft must never
 * restore unrelated comments deleted after this window opened. */
function merge(base: Row[], next: Row[], latest: Row[], protect?: string) {
  if (base.length > MAX_REVIEW_COMMENTS || next.length > MAX_REVIEW_COMMENTS) return null;
  const before = byId(base);
  const desired = byId(next);
  const saved = byId(latest);
  if (before.size !== base.length || desired.size !== next.length) return null;
  const affected = new Set<string>();
  for (const row of base) if (!equal(row, desired.get(row.id))) affected.add(row.id);
  for (const row of next) if (!equal(row, before.get(row.id))) affected.add(row.id);
  if (protect) affected.add(protect); // Even saving an unchanged edit needs the same original.
  for (const id of affected) {
    const old = before.get(id);
    const value = desired.get(id);
    if (!equal(old, saved.get(id))) return null;
    if (old && value && (old.workspace !== value.workspace || old.path !== value.path || old.session !== value.session)) {
      return null;
    }
  }
  const result = latest.flatMap(row => affected.has(row.id) ? desired.get(row.id) ?? [] : row);
  // Undo returns to its original position relative to surviving siblings.
  for (let i = next.length - 1; i >= 0; i--) {
    const row = next[i];
    if (!affected.has(row.id) || saved.has(row.id)) continue;
    const after = next[i + 1];
    const index = after && result.findIndex(item => item.id === after.id);
    result.splice(index >= 0 ? index : result.length, 0, row);
  }
  return result;
}

/** Synchronous inside the shared revision transaction. Never copy a source
 * line, filename preview or comment body to the coordination database. */
export function writeSourceChanges(base: Row[], desired: Row[], protect?: string, receipt?: ReviewRevision): Write {
  try {
    const current = readSourceRecord();
    if (current.blocked) return { error: UNREADABLE };
    if (current.revision !== receipt?.observed) {
      return { error: REVISION, mismatch: { observed: receipt?.observed, revision: current.revision } };
    }
    const notes = merge(named(base), named(desired), current.notes, protect);
    if (!notes) return { error: protect ? CHANGED_SOURCE_COMMENT : CONFLICT };
    const revision = receipt && 'sc-' + sourceCommentId();
    const encoded = encodeSourceComments(notes, revision);
    if (!encoded) return { error: 'File comment storage is full. Delete or shorten a comment first.' };
    if (localStorage.getItem(KEY) !== current.raw || localStorage.getItem(LEGACY) !== current.legacy) {
      return { error: CONFLICT };
    }
    localStorage.setItem(KEY, encoded);
    if (localStorage.getItem(KEY) !== encoded) return { error: CONFLICT };
    receipt?.advance(revision);
    if (localStorage.getItem(LEGACY) !== current.legacy) return { error: CONFLICT };
    if (current.legacy !== null) localStorage.removeItem(LEGACY);
    return { notes };
  } catch {
    return { error: STORAGE };
  }
}

/** Explicitly reconcile the two revisions only for the same displayed
 * collection. Never rewrite comments or replay the previous edit here. */
export function repairSourceRevision(displayed: Row[], mismatch: Mismatch, receipt: ReviewRevision) {
  const current = readSourceRecord();
  if (current.blocked || !same(current.notes, displayed) ||
      mismatch.observed !== receipt.observed || mismatch.revision !== current.revision) return false;
  receipt.advance(current.revision);
  return true;
}

export function useSourceCommentStorage(
  visible: Row[], get: () => Row[], show: (rows: Row[]) => void, warn: (message: string) => void,
) {
  const durable = useRef(named(visible));
  const pending = useRef<AbortController | null>(null);
  const attempted = useRef<Row[] | null>(null);
  const [mismatch, setMismatch] = useState<Mismatch | null>(null);
  const [busy, setBusy] = useState(false);
  useLayoutEffect(() => () => {
    pending.current?.abort();
    pending.current = null;
  }, []);

  function refresh() {
    const rows = get();
    if (pending.current || !same(named(rows), durable.current)) return;
    try {
      const latest = readSourceRecord();
      if (latest.blocked || same(latest.notes, durable.current)) return;
      durable.current = latest.notes;
      show([...latest.notes, ...drafts(rows)]);
    } catch { /* Leave the displayed comments and drafts intact. */ }
  }

  useEffect(() => {
    const storage = (event: StorageEvent) => {
      if (event.key === KEY || event.key === LEGACY || event.key === null) refresh();
    };
    window.addEventListener('storage', storage);
    refresh();
    return () => window.removeEventListener('storage', storage);
  }, [busy]);

  async function serialize(valid: () => boolean, run: (receipt?: ReviewRevision) => string | null) {
    if (pending.current) return BUSY;
    if (!valid()) return CONFLICT;
    const controller = new AbortController();
    let writing: Mismatch | null = null;
    pending.current = controller;
    setBusy(true);
    const timer = window.setTimeout(() => controller.abort(), 3000);
    try {
      const locks = navigator.locks;
      if (!locks?.request && typeof indexedDB === 'undefined') return run();
      let error: string | null = BUSY;
      const guarded = () => withReviewRevision(controller.signal, receipt => {
        if (pending.current === controller && !controller.signal.aborted) {
          error = valid() ? run({
            observed: receipt.observed,
            advance: revision => {
              writing = { observed: receipt.observed, revision };
              receipt.advance(revision);
            },
          }) : CONFLICT;
        }
      }, 'source');
      if (locks?.request) await locks.request(KEY, { signal: controller.signal }, guarded);
      else await guarded();
      return error;
    } catch {
      if (writing && pending.current === controller) {
        setMismatch(writing);
        return REVISION;
      }
      return BUSY;
    } finally {
      window.clearTimeout(timer);
      if (pending.current === controller) {
        pending.current = null;
        setBusy(false);
        refresh();
      }
    }
  }

  function save(desired: Row[], valid: () => boolean, id?: string) {
    return serialize(() => get() === visible && valid(), receipt => {
      const result = writeSourceChanges(durable.current, desired, id, receipt);
      if ('error' in result) {
        setMismatch(result.mismatch ?? null);
        return result.error;
      }
      setMismatch(null);
      durable.current = result.notes;
      show([...result.notes, ...drafts(desired)]);
      return null;
    });
  }

  // Only first-send confirmation and confirmed session deletion change
  // named rows outside an editor. Keep unsaved local changes in memory on
  // failure, and include them in the next explicit write.
  useEffect(() => {
    if (busy || pending.current || attempted.current === visible || same(named(visible), durable.current)) return;
    attempted.current = visible;
    void save(visible, () => true).then(error => {
      if (error && get() === visible) warn(error + ' Local changes remain in this window.');
    });
  }, [visible, busy]);

  function repair(valid: () => boolean) {
    return serialize(() => get() === visible && valid(), receipt => {
      if (!receipt || !mismatch || !repairSourceRevision(durable.current, mismatch, receipt)) return CONFLICT;
      setMismatch(null);
      return null;
    });
  }

  return { save, repair: mismatch ? repair : null };
}
