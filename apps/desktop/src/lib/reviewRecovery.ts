import { historyKey } from './historyNamespace';
import {
  decodeReviewComments, MAX_REVIEW_RECORD_CHARS, nextReviewCommentId,
  REVIEW_COMMENTS_LEGACY_STORAGE_KEY as LEGACY, REVIEW_COMMENTS_STORAGE_KEY as KEY,
  REVIEW_COMMENTS_VERSION, type ReviewComment, type ReviewCommentStorage,
} from './reviewComments';
import type { ReviewRevision } from './reviewCommentRevision';

export const REVIEW_BACKUP_KEY = historyKey('truongcode.ui.reviewCommentBackups.v1');
type Entry = { key: typeof KEY | typeof LEGACY; raw: string };
const MAX_BACKUPS = 32;
const pack = (records: Entry[]) => JSON.stringify({ version: 1, records });

/** A backup contains only unreadable input strings. Escape embedded CRs,
 * NULs and unpaired surrogates losslessly for copying as one JSON document.
 * Never re-export extra fields or treat an unknown backup as empty. */
function entries(raw: string | null): Entry[] | null {
  if (raw === null) return [];
  if (raw.length > MAX_REVIEW_RECORD_CHARS) return null;
  try {
    const value = JSON.parse(raw);
    if (value?.version !== 1 || !Array.isArray(value.records) ||
        !value.records.length || value.records.length > MAX_BACKUPS) return null;
    const rows: Entry[] = [];
    for (const item of value.records) {
      if ((item?.key !== KEY && item?.key !== LEGACY) ||
          typeof item.raw !== 'string' || !decodeReviewComments(item.raw).malformed) return null;
      rows.push({ key: item.key, raw: item.raw });
    }
    return pack(rows) === raw ? rows : null;
  } catch { return null; }
}

export function savedReviewBackup(storage?: ReviewCommentStorage): string | null {
  try {
    const raw = (storage ?? window.localStorage).getItem(REVIEW_BACKUP_KEY);
    return raw && entries(raw) ? raw : null;
  } catch { return null; }
}

export interface ReviewRecovery {
  raw: string | null;
  legacy: string | null;
  observed?: string;
  unreadable: Entry[];
  fallback: ReviewComment[] | null;
  fallbackBlocked: boolean;
}

/** Inspect both generations only after a failed save. A future format,
 * oversized record or partially decoded fallback is never recoverable here. */
export function reviewRecovery(
  storage: ReviewCommentStorage,
  previous: { raw: string | null; legacy?: string | null },
  observed?: string,
): ReviewRecovery | null {
  try {
    const raw = storage.getItem(KEY);
    const legacy = storage.getItem(LEGACY);
    if (previous.raw !== raw || (previous.legacy !== undefined && previous.legacy !== legacy)) return null;
    const current = decodeReviewComments(raw);
    const older = decodeReviewComments(legacy);
    if (current.comments || (current.blocked && !current.malformed)) return null;
    const unreadable: Entry[] = [];
    if (current.malformed && raw !== null) unreadable.push({ key: KEY, raw });
    if (older.malformed && legacy !== null) unreadable.push({ key: LEGACY, raw: legacy });
    if (!unreadable.length || unreadable.reduce((n, row) => n + row.raw.length, 0) > MAX_REVIEW_RECORD_CHARS ||
        pack(unreadable).length > MAX_REVIEW_RECORD_CHARS) return null;
    // A separate unsupported legacy payload locks recovery. Keep only
    // the damaged input available to copy, never the protected payload.
    return { raw, legacy, observed, unreadable, fallback: older.comments,
      fallbackBlocked: older.blocked && !older.malformed };
  } catch { return null; }
}

function matches(storage: ReviewCommentStorage, source: ReviewRecovery) {
  return storage.getItem(KEY) === source.raw && storage.getItem(LEGACY) === source.legacy;
}

export function unreadableReviewBackup(source: ReviewRecovery): string | null {
  try {
    return matches(window.localStorage, source) ? pack(source.unreadable) : null;
  } catch { return null; }
}

/** Synchronous inside the same cross-window transaction as normal saves.
 * Recover the whole last-readable collection, never the pending edit or a
 * single project's subset. The original backup remains usable on write failure. */
export function recoverReviewComments(
  source: ReviewRecovery, readable: ReviewComment[], receipt?: ReviewRevision, target?: ReviewCommentStorage,
): 'recovered' | 'backup' | 'conflict' {
  try {
    const storage = target ?? window.localStorage;
    if (receipt?.observed !== source.observed) return 'conflict';
    const verified = reviewRecovery(storage, source, source.observed);
    if (!verified || verified.fallbackBlocked ||
        (verified.fallback && JSON.stringify(verified.fallback) !== JSON.stringify(readable))) {
      return 'conflict';
    }
    const prior = storage.getItem(REVIEW_BACKUP_KEY);
    const records = entries(prior);
    if (!records) return 'backup';
    for (const item of verified.unreadable) {
      if (!records.some(row => item.key === row.key && item.raw === row.raw)) records.push(item);
    }
    if (records.length > MAX_BACKUPS) return 'backup';
    const backup = pack(records);
    const revision = receipt && nextReviewCommentId();
    const restored = JSON.stringify({ version: REVIEW_COMMENTS_VERSION, revision, comments: readable });
    if (backup.length > MAX_REVIEW_RECORD_CHARS || decodeReviewComments(restored).blocked) return 'backup';
    if (!matches(storage, source) || storage.getItem(REVIEW_BACKUP_KEY) !== prior) return 'conflict';
    if (prior !== backup) storage.setItem(REVIEW_BACKUP_KEY, backup);
    if (storage.getItem(REVIEW_BACKUP_KEY) !== backup) return 'backup';
    if (!matches(storage, source)) return 'conflict';
    storage.setItem(KEY, restored);
    if (storage.getItem(KEY) !== restored) return 'conflict';
    receipt?.advance(revision);
    return 'recovered';
  } catch { return 'backup'; }
}
