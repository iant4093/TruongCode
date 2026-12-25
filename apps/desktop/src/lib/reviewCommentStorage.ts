import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { exactReviewRows, sameCommentRow, sameCommentRows, type QuotedThread } from './reviewCommentQuotes';
export { sameCommentRows } from './reviewCommentQuotes';
import {
  decodeReviewComments, loadReviewComments, MAX_REVIEW_COMMENTS, MAX_REVIEW_RECORD_CHARS,
  REVIEW_COMMENT_ERRORS, REVIEW_COMMENTS_LEGACY_STORAGE_KEY as LEGACY, REVIEW_COMMENTS_STORAGE_KEY as KEY,
  REVIEW_COMMENTS_VERSION, nextReviewCommentId, reviewThreadRootId, type ReviewComment, type ReviewCommentStorage,
} from './reviewComments';
import { withReviewRevision, type ReviewRevision } from './reviewCommentRevision';
import {
  recoverReviewComments, REVIEW_BACKUP_KEY, reviewRecovery, savedReviewBackup, type ReviewRecovery,
} from './reviewRecovery';

const messages = {
  conflict: 'This thread changed in another window. Your changes were not saved. Cancel any open edit and review the latest comments.',
  damaged: 'Some saved comments could not be read. No changes were written.',
  unreadable: 'Saved comments are unreadable. Your change has not been saved.',
  backup: 'Could not verify the backup or restore saved comments. Your change is still pending.',
  recovered: 'Backup saved on this device. Retry your change to save it.',
  receipt: 'Comments changed in another window or the saved revision is missing. Review the saved comments before trying again.',
  busy: 'Could not lock saved comments. Try again.',
  full: REVIEW_COMMENT_ERRORS.limit,
  storage: REVIEW_COMMENT_ERRORS.storage,
};
type Problem = keyof typeof messages;
type Mismatch = { observed?: string; revision?: string };
type WriteResult =
  | { ok: false; problem: Problem; mismatch?: Mismatch; recovery?: ReviewRecovery }
  | { ok: true; comments: ReviewComment[]; durable: ReviewComment[] };
type Commit = (comments: ReviewComment[]) => boolean;

function index(rows: ReviewComment[]) {
  return new Map(rows.map(row => [row.id, row]));
}

/** A reply, edit, resolve or deletion depends on the whole thread the
 * reviewer saw. In particular, a cascade must never delete a new reply. */
function merge(base: ReviewComment[], desired: ReviewComment[], latest: ReviewComment[], protectedId?: string | null) {
  const before = index(base);
  const after = index(desired);
  const changed = new Set<string>();
  for (const row of base) if (!sameCommentRow(row, after.get(row.id))) changed.add(reviewThreadRootId(row));
  for (const row of desired) if (!sameCommentRow(row, before.get(row.id))) changed.add(reviewThreadRootId(row));
  const edit = protectedId ? before.get(protectedId) : null;
  const guard = edit && reviewThreadRootId(edit);
  const affected = (row: ReviewComment) => changed.has(reviewThreadRootId(row));
  const watched = (row: ReviewComment) => affected(row) || reviewThreadRootId(row) === guard;
  if (!sameCommentRows(base.filter(watched), latest.filter(watched))) return null;
  return latest.filter(row => !affected(row)).concat(desired.filter(affected));
}

function readLocal(storage: ReviewCommentStorage) {
  const raw = storage.getItem(KEY);
  const current = decodeReviewComments(raw);
  const legacy = current.comments || current.blocked ? undefined : storage.getItem(LEGACY);
  const latest = legacy === undefined ? current : decodeReviewComments(legacy);
  return { raw, legacy, ...latest };
}

/** A failed read must not look like an empty, verified comment list. */
export function readReviewQuoteRows(): ReviewComment[] | null {
  try {
    const record = readLocal(window.localStorage);
    return record.blocked ? null : record.comments ?? [];
  } catch {
    return null;
  }
}

/** A storage event may still be queued behind an explicit reveal. */
export function savedReviewTarget(target: QuotedThread, displayed: ReviewComment[]) {
  return exactReviewRows(target, displayed) && exactReviewRows(target, readReviewQuoteRows());
}

/** Called synchronously inside one origin-wide transaction. Keep only the
 * intended thread delta, including prior memory-only writes after a quota
 * failure. Never evict a different workspace to make space. */
export function writeReviewChanges(
  base: ReviewComment[], desired: ReviewComment[], protectedId?: string | null, target?: ReviewCommentStorage,
  receipt?: ReviewRevision,
): WriteResult {
  const conflict = { ok: false, problem: 'conflict' } as const;
  const damaged = { ok: false, problem: 'damaged' } as const;
  let storage: ReviewCommentStorage;
  let latest;
  try {
    storage = target ?? window.localStorage;
    latest = readLocal(storage);
    if (latest.malformed) {
      const recovery = reviewRecovery(storage, latest, receipt?.observed);
      if (recovery) return { ok: false, problem: 'unreadable', recovery };
    }
    if (latest.blocked) return damaged;
  } catch {
    return { ok: true, comments: desired, durable: base };
  }
  const { raw, legacy } = latest;
  if (receipt?.observed !== latest.revision) {
    return { ok: false, problem: 'receipt', mismatch: { observed: receipt?.observed, revision: latest.revision } };
  }
  const durable = latest.comments ?? [];
  const merged = merge(base, desired, durable, protectedId);
  if (!merged) return conflict;
  if (merged.length > MAX_REVIEW_COMMENTS) return { ok: false, problem: 'full' };
  const revision = receipt && nextReviewCommentId();
  const serialized = JSON.stringify({ version: REVIEW_COMMENTS_VERSION, revision, comments: merged });
  if (serialized.length > MAX_REVIEW_RECORD_CHARS) return { ok: false, problem: 'full' };
  const checked = decodeReviewComments(serialized);
  if (checked.blocked || !checked.comments) return conflict;
  const comments = checked.comments;
  try {
    // Catch non-cooperating legacy writers and interrupted storage migration.
    if (storage.getItem(KEY) !== raw || (legacy !== undefined && storage.getItem(LEGACY) !== legacy)) return conflict;
    storage.setItem(KEY, serialized);
  } catch {
    return { ok: true, comments, durable };
  }
  try {
    if (storage.getItem(KEY) !== serialized) return conflict;
  } catch {
    return { ok: false, problem: 'receipt', mismatch: { observed: receipt?.observed, revision } };
  }
  receipt?.advance(revision);
  if (legacy != null) {
    try {
      if (storage.getItem(LEGACY) === legacy) storage.removeItem?.(LEGACY);
    } catch { /* The v2 record is already durable. */ }
  }
  return { ok: true, comments, durable: comments };
}

/** Explicit user recovery for a missing or stale receipt. Check both
 * revisions and every saved row. Do not write comments or replay a draft. */
export function repairReviewRevision(
  displayed: ReviewComment[], mismatch: Mismatch, receipt: ReviewRevision, storage: ReviewCommentStorage,
) {
  const latest = readLocal(storage);
  if (latest.blocked || !sameCommentRows(displayed, latest.comments ?? [])) return false;
  if (receipt.observed === latest.revision) return true;
  if (receipt.observed !== mismatch.observed || latest.revision !== mismatch.revision) return false;
  receipt.advance(latest.revision);
  return true;
}

type Editor = { commentId: string | null; parentId: string | null };

/** Pin the displayed base during an edit or delete confirmation. A storage
 * event may update an idle panel but cannot replace a draft's old target. */
export function useReviewCommentStorage(scope: object | null, editor: Editor | null, deletion: string | null) {
  const [comments, show] = useState(() => loadReviewComments());
  const current = useRef(comments);
  const durable = useRef(comments);
  const owner = useRef(scope);
  const pending = useRef<AbortController | null>(null);
  const [problem, warn] = useState<Problem | null>(null);
  const [mismatch, setMismatch] = useState<Mismatch | null>(null);
  const [recovery, setRecovery] = useState<ReviewRecovery | null>(null);
  const [confirming, setConfirming] = useState(false);
  const [hasBackup, setHasBackup] = useState(() => savedReviewBackup() !== null);
  const [busy, setBusy] = useState(false);
  const editing = !!editor || !!deletion;

  useLayoutEffect(() => {
    owner.current = scope;
    setBusy(false);
    setRecovery(null);
    setConfirming(false);
    warn(previous => previous === 'unreadable' || previous === 'recovered' || previous === 'backup' ? null : previous);
    return () => {
      owner.current = null;
      pending.current?.abort();
      pending.current = null;
    };
  }, [scope]);

  useEffect(() => {
    const changed = (event: StorageEvent) => {
      if (event.key === null || event.key === REVIEW_BACKUP_KEY) setHasBackup(savedReviewBackup() !== null);
      if (event.key === null || event.key === KEY || event.key === LEGACY) {
        setRecovery(null);
        setConfirming(false);
      }
    };
    window.addEventListener('storage', changed);
    return () => window.removeEventListener('storage', changed);
  }, []);

  useEffect(() => {
    if (editing || busy || current.current !== durable.current) return;
    const refresh = (event?: StorageEvent) => {
      if (event && event.key !== null && event.key !== KEY && event.key !== LEGACY) return;
      if (pending.current || current.current !== durable.current) return;
      const latest = loadReviewComments();
      if (sameCommentRows(latest, durable.current)) return;
      current.current = durable.current = latest;
      show(latest);
    };
    window.addEventListener('storage', refresh);
    refresh();
    return () => window.removeEventListener('storage', refresh);
  }, [editing, busy]);

  function serialize(action: (receipt?: ReviewRevision) => void) {
    const valid = () => scope !== null && owner.current === scope && current.current === comments;
    if (!valid() || pending.current) return;
    let locks;
    try { locks = navigator.locks; } catch { warn('busy'); return; }
    // Legacy stores without either coordination API keep synchronous
    // compare and readback checks. Never downgrade a revisioned record.
    if (!locks?.request && typeof indexedDB === 'undefined') return action();

    const controller = new AbortController();
    let committing: Mismatch | null = null;
    pending.current = controller;
    setBusy(true);
    const timer = window.setTimeout(() => controller.abort(), 3000);
    const finish = () => {
      window.clearTimeout(timer);
      if (pending.current === controller) {
        pending.current = null;
        setBusy(false);
      }
    };
    const failed = () => {
      if (committing && owner.current) {
        // A write reached localStorage, but the receipt transaction
        // aborted. It is unsafe to infer which version is current.
        setMismatch(committing);
        warn('receipt');
      } else if (pending.current === controller && valid()) warn('busy');
      finish();
    };
    const run = () => withReviewRevision(controller.signal, receipt => {
      if (controller.signal.aborted || pending.current !== controller || !valid()) return;
      action({
        observed: receipt.observed,
        advance: revision => {
          committing = { observed: receipt.observed, revision };
          receipt.advance(revision);
        },
      });
    });
    try {
      const work = locks?.request ? locks.request(KEY, { signal: controller.signal }, run) : run();
      void work.then(finish, failed);
    } catch { failed(); }
  }

  function write(action: (commit: Commit) => void) {
    serialize(receipt => action(next => {
      const result = writeReviewChanges(durable.current, next, editor?.commentId ?? editor?.parentId ?? deletion,
        undefined, receipt);
      setConfirming(false);
      if (!result.ok) {
        setRecovery(result.recovery ?? null);
        setMismatch(result.mismatch ?? null);
        warn(result.problem);
        return false;
      }
      current.current = result.comments;
      durable.current = result.durable;
      show(result.comments);
      setRecovery(null);
      setMismatch(null);
      warn(result.comments === result.durable ? null : 'storage');
      return true;
    }));
  }

  function recover() {
    if (!recovery || !confirming) return;
    serialize(receipt => {
      const result = recoverReviewComments(recovery, durable.current, receipt);
      setHasBackup(savedReviewBackup() !== null);
      setConfirming(false);
      if (result !== 'backup') setRecovery(null);
      warn(result);
    });
  }

  function repair() {
    if (editing || !mismatch) return;
    serialize(receipt => {
      if (receipt && repairReviewRevision(durable.current, mismatch, receipt, window.localStorage)) {
        setMismatch(null);
        warn(current.current === durable.current ? null : 'storage');
      } else {
        warn('conflict');
        setMismatch(null);
      }
    });
  }
  return {
    comments, current, write, busy, warning: problem && messages[problem],
    repair: mismatch && !editing ? repair : null,
    recovery: recovery && {
      source: recovery, count: durable.current.length, confirming, setConfirming, recover,
      allowed: !recovery.fallbackBlocked && (!recovery.fallback || sameCommentRows(recovery.fallback, durable.current)),
    },
    hasBackup, recovered: problem === 'recovered',
  };
}
