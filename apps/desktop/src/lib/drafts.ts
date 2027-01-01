// Composer drafts + prompt history (T18) — pure, validated, persisted in
// localStorage under versioned keys.
//
// * Drafts: one composer text per active session (`session:<id>`) plus a
//   separate `new` bucket for the zero-session new-thread composer. Every
//   write is defensive (corrupt/missing/oversized values are dropped), the
//   map is capped so it can never grow into a multi-megabyte blob, and an
//   empty draft removes its entry. The host never reads this store.
// * Prompt history: newest-first sent prompts (global, max 50), trimmed,
//   consecutive duplicates collapsed, persisted across restarts. The composer
//   enters recall only at the start of the draft, including wrapped text.
//
// No React/DOM/Tauri here so the logic is unit-testable in isolation.

import type { QueueTarget } from '../contract';
import { cleanTarget, queueTarget, sameQueueTarget } from './queueTarget';
import { DRAFT_REVISION, newDraftRevision, type DraftReceipt } from './draftRevision';
import { historyKey } from './historyNamespace';
import { isPrivateCommand } from './secretCommands';

export interface ComposerStorage {
  getItem: (key: string) => string | null;
  setItem: (key: string, value: string) => void;
  draftReceipt?: DraftReceipt;
}

export const DRAFTS_STORAGE_KEY = historyKey('truongcode.composer.drafts.v1');
export const PROMPT_HISTORY_STORAGE_KEY = historyKey('truongcode.composer.history.v1');
/** Storage key for the composer shown before any session exists. */
export const NEW_THREAD_DRAFT_KEY = 'new';
/** Longest single draft persisted (larger text stays in memory only). */
export const MAX_DRAFT_LENGTH = 50_000;
/** Max active entries. Ordinary typing never evicts another saved draft. */
export const MAX_DRAFT_ENTRIES = 20;
/** Keep an explicit recovery separate from the ordinary draft pruning limit. */
export const MAX_RETAINED_DRAFTS = 8;
/** Longest prompt remembered in the recall history. */
export const MAX_HISTORY_PROMPT_LENGTH = 10_000;
/** Most recent prompts remembered (newest first). */
export const MAX_PROMPT_HISTORY = 50;

const SCHEMA_VERSION = 1;

export type DraftMap = Record<string, string>;
export type DraftOwner = Extract<QueueTarget, { kind: 'chat' }>;
export type DraftOwners = ReadonlyMap<string, DraftOwner>;
export interface RetainedDraft {
  owner: DraftOwner;
  text: string;
}
export interface DraftTransfer {
  kind: 'keep' | 'restore';
  draft: RetainedDraft;
  chat: DraftOwner;
  /** Previously kept versions of this exact owner, in review order. Required
   * to keep another version or restore from a multi-version selection. */
  reviewedVersions?: readonly RetainedDraft[];
}
export interface DraftState {
  drafts: DraftMap;
  owners: Map<string, DraftOwner>;
  retained?: readonly RetainedDraft[];
}
export type HistoryDirection = 'older' | 'newer';

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function defaultStorage(): ComposerStorage | null {
  try {
    if (typeof window === 'undefined' || window.localStorage === undefined) return null;
    return window.localStorage;
  } catch {
    return null;
  }
}

/** localStorage bucket for a session's draft (`null` → the new-thread bucket). */
export function draftStorageKey(sessionId: string | null | undefined): string {
  const id = typeof sessionId === 'string' ? sessionId.trim() : '';
  return id.length > 0 ? `session:${id}` : NEW_THREAD_DRAFT_KEY;
}

/** True for `new` and non-empty `session:<id>` keys. */
export function isDraftKey(key: string): boolean {
  const trimmed = key.trim();
  if (trimmed === NEW_THREAD_DRAFT_KEY) return true;
  return trimmed.startsWith('session:') && trimmed.slice('session:'.length).trim().length > 0;
}

function cleanDrafts(source: Record<string, unknown>): DraftMap {
  const entries: Array<[string, string]> = [];
  for (const [rawKey, value] of Object.entries(source)) {
    const key = rawKey.trim();
    if (!isDraftKey(key)) continue;
    if (typeof value !== 'string') continue;
    if (value.length === 0 || value.length > MAX_DRAFT_LENGTH || isPrivateCommand(value)) continue;
    entries.push([key, value]);
  }
  // Keep the most recently written entries (object insertion order).
  while (entries.length > MAX_DRAFT_ENTRIES) entries.shift();
  return Object.fromEntries(entries);
}

function retainedDraft(raw: unknown): RetainedDraft | undefined {
  if (!isRecord(raw) || Object.keys(raw).length !== 2 || !isRecord(raw.owner) ||
      typeof raw.owner.sessionId !== 'string' || typeof raw.text !== 'string' ||
      !raw.text || raw.text.length > MAX_DRAFT_LENGTH || isPrivateCommand(raw.text)) return;
  const owner = cleanTarget(raw.owner, draftStorageKey(raw.owner.sessionId));
  if (owner?.kind === 'chat' && owner.createdAt > 0) return { owner, text: raw.text };
}

export function sameRetainedDraft(a: RetainedDraft, b: RetainedDraft) {
  return a.text === b.text && sameQueueTarget(a.owner, b.owner);
}

function emptyDrafts(): DraftState {
  return { drafts: {}, owners: new Map() };
}

/** The text and its optional owner live in one record. A malformed owner
 * must never turn a bound draft into apparently unbound legacy text. */
function parseDraftState(raw: unknown): DraftState {
  if (!isRecord(raw) || raw.version !== SCHEMA_VERSION || !isRecord(raw.drafts)) return emptyDrafts();
  if ('revision' in raw && (typeof raw.revision !== 'string' || !DRAFT_REVISION.test(raw.revision))) return emptyDrafts();
  const drafts = cleanDrafts(raw.drafts);
  const owners = new Map<string, DraftOwner>();
  if ('owners' in raw) {
    if (!isRecord(raw.owners)) return emptyDrafts();
    for (const [key, stamp] of Object.entries(raw.owners)) {
      if (!Object.hasOwn(drafts, key.trim())) continue;
      const id = key.slice('session:'.length);
      const owner = key.startsWith('session:') && isRecord(stamp) && Object.keys(stamp).length === 2 &&
        typeof stamp.workspace === 'string' && typeof stamp.createdAt === 'number'
        ? queueTarget(stamp.workspace, id, stamp.createdAt) : undefined;
      if (owner?.kind !== 'chat' || owner.createdAt <= 0 || key !== draftStorageKey(owner.sessionId)) {
        delete drafts[key.trim()];
        continue;
      }
      owners.set(id, owner);
    }
  }
  if (!('retained' in raw)) return 'retainedVersions' in raw ? emptyDrafts() : { drafts, owners };
  if (!Array.isArray(raw.retained) || !raw.retained.length || raw.retained.length > MAX_RETAINED_DRAFTS) {
    return emptyDrafts();
  }
  const retained: RetainedDraft[] = [];
  for (const row of raw.retained) {
    const item = retainedDraft(row);
    if (!item || retained.some(prior => sameQueueTarget(prior.owner, item.owner))) return emptyDrafts();
    retained.push(item);
  }
  if ('retainedVersions' in raw) {
    const versions = raw.retainedVersions;
    if (!Array.isArray(versions) || !versions.length ||
        versions.length + retained.length > MAX_RETAINED_DRAFTS) return emptyDrafts();
    let previous = 0;
    for (const row of versions) {
      if (!isRecord(row) || Object.keys(row).length !== 2 || typeof row.index !== 'number' ||
          !Number.isInteger(row.index) || row.index <= previous || row.index > retained.length) return emptyDrafts();
      const item = retainedDraft(row.draft);
      if (!item || !retained.slice(0, row.index).some(prior => sameQueueTarget(prior.owner, item.owner)) ||
          retained.some(prior => sameRetainedDraft(prior, item))) return emptyDrafts();
      retained.splice(row.index, 0, item);
      previous = row.index;
    }
  }
  return { drafts, owners, retained };
}

export function parseDrafts(raw: unknown): DraftMap {
  return parseDraftState(raw).drafts;
}

/** Load the text and owner from the same storage read. */
export function loadDraftState(storage: ComposerStorage | null = defaultStorage()): DraftState {
  try {
    const raw = storage?.getItem(DRAFTS_STORAGE_KEY);
    return raw ? parseDraftState(JSON.parse(raw) as unknown) : emptyDrafts();
  } catch {
    return emptyDrafts();
  }
}

export function loadDrafts(storage: ComposerStorage | null = defaultStorage()): DraftMap {
  return loadDraftState(storage).drafts;
}

function encodeDrafts(
  source: DraftMap, revision?: string, bindings?: DraftOwners, retained?: readonly RetainedDraft[],
) {
  const drafts = cleanDrafts(source);
  const owners: Record<string, Pick<DraftOwner, 'workspace' | 'createdAt'>> = {};
  for (const key of Object.keys(drafts)) {
    if (!key.startsWith('session:')) continue;
    const owner = bindings?.get(key.slice('session:'.length));
    if (owner) owners[key] = { workspace: owner.workspace, createdAt: owner.createdAt };
  }
  // Keep v1's original one-row-per-owner list readable. Older readers can
  // still see active drafts but refuse to rewrite an extended wire image.
  const first: RetainedDraft[] = [];
  const versions: { index: number; draft: RetainedDraft }[] = [];
  retained?.forEach((draft, index) => {
    if (first.some(item => sameQueueTarget(item.owner, draft.owner))) versions.push({ index, draft });
    else first.push(draft);
  });
  return JSON.stringify({ version: SCHEMA_VERSION, drafts, revision,
    owners: Object.keys(owners).length ? owners : undefined, retained: first.length ? first : undefined,
    retainedVersions: versions.length ? versions : undefined });
}

/** A missing key or canonical legacy map has no revision. Never normalize
 * ambiguous bytes into an apparently empty, writable record. */
export function draftRecord(raw: string | null): DraftState & { revision?: string } | null {
  if (raw === null) return emptyDrafts();
  try {
    const value: unknown = JSON.parse(raw);
    if (!isRecord(value)) return null;
    const revision = value.revision;
    if (revision !== undefined && (typeof revision !== 'string' || !DRAFT_REVISION.test(revision))) return null;
    const saved = parseDraftState(value);
    return raw === encodeDrafts(saved.drafts, revision, saved.owners, saved.retained) ? { ...saved, revision } : null;
  } catch {
    return null;
  }
}

type DraftChange = (
  disk: DraftMap, owners: Map<string, DraftOwner>, retained: RetainedDraft[],
) => DraftMap | null;

/** Never publish an editor's cached map. Check the current wire image again
 * before writing, and re-evaluate an ordinary edit at most once if it moved.
 * Separate storage calls are not atomic across processes. */
function updateDrafts(
  storage: ComposerStorage | null, change: DraftChange, retry = true,
  review?: { expected?: string; published?: string },
): DraftMap | null {
  if (!storage) return null;
  try {
    const raw = storage.getItem(DRAFTS_STORAGE_KEY);
    const record = draftRecord(raw);
    const receipt = storage.draftReceipt;
    if (!record || (review?.expected !== undefined && raw !== review.expected) ||
        (receipt && !receipt.matches(raw))) return null;
    const disk = record.drafts;
    const retained = [...(record.retained ?? [])];
    const next = change(disk, record.owners, retained);
    if (!next || next === disk) return next;
    if (record.revision && !receipt) return null;
    const revision = receipt && newDraftRevision();
    const encoded = encodeDrafts(next, revision, record.owners, retained);
    if (storage.getItem(DRAFTS_STORAGE_KEY) !== raw) return retry ? updateDrafts(storage, change, false, review) : null;
    storage.setItem(DRAFTS_STORAGE_KEY, encoded);
    if (revision) receipt?.written(encoded, revision);
    if (storage.getItem(DRAFTS_STORAGE_KEY) !== encoded) return null;
    if (review) review.published = encoded;
    return next;
  } catch {
    return null;
  }
}

function validOwner(id: string, owner: DraftOwner) {
  return owner.kind === 'chat' && owner.createdAt > 0 &&
    sameQueueTarget(owner, queueTarget(owner.workspace, id, owner.createdAt));
}

function changeSavedDraft(
  id: string, expected: string, value: string, storage: ComposerStorage | null, owner?: DraftOwner,
  known?: { drafts: DraftMap; owners?: DraftOwners }, restore?: { owner?: DraftOwner },
) {
  if (!id || id.trim() !== id || value.length > MAX_DRAFT_LENGTH || isPrivateCommand(value) ||
      (owner && !validOwner(id, owner))) return null;
  const key = draftStorageKey(id);
  let previous: DraftOwner | undefined;
  const drafts = updateDrafts(storage, (disk, owners) => {
    previous = owners.get(id);
    if (draftForSessionId(disk, id) !== expected || (previous && !sameQueueTarget(previous, owner)) ||
        (restore && owner && expected && !previous)) return null;
    if (expected === value) return disk;
    const next = setDraftEntry(disk, key, value);
    // The map helper can explicitly authorize a known older entry. The
    // composer never supplies any. Equal text alone does not prove identity.
    for (const other of Object.keys(disk)) {
      if (other === key || next[other] === disk[other]) continue;
      const stamp = owners.get(other.slice('session:'.length));
      if (other === NEW_THREAD_DRAFT_KEY || known?.drafts[other] !== disk[other] ||
          (stamp && !sameQueueTarget(stamp, known.owners?.get(stamp.sessionId)))) return null;
    }
    const nextOwner = restore ? restore.owner : owner;
    if (nextOwner && value) owners.set(id, nextOwner);
    else owners.delete(id);
    return draftForSessionId(next, id) === value ? next : null;
  }, !!known);
  return drafts && { drafts, previous };
}

/** A delayed admission or explicit recovery must not replace a newer
 * editor or evict another chat. A same-text check never acquires ownership. */
export function replaceSavedDraft(
  id: string, expected: string, value: string, storage: ComposerStorage | null = defaultStorage(), owner?: DraftOwner,
): DraftMap | null {
  return changeSavedDraft(id, expected, value, storage, owner)?.drafts ?? null;
}

/** A rollback restores the previous stamp as well as the text. In
 * particular it cannot bind a previously unowned legacy entry. */
export function publishNamedDraft(
  id: string, expected: string, value: string, storage: ComposerStorage | null = defaultStorage(), owner?: DraftOwner,
) {
  const saved = changeSavedDraft(id, expected, value, storage, owner);
  if (!saved) return null;
  return (driver: ComposerStorage | null = defaultStorage()) =>
    !!changeSavedDraft(id, value, expected, driver, owner, undefined, { owner: saved.previous });
}

export function saveNamedDraft(
  id: string, expected: string, value: string, known: DraftMap, storage: ComposerStorage | null = defaultStorage(),
  owner?: DraftOwner, knownOwners?: DraftOwners,
): boolean {
  return !!changeSavedDraft(id, expected, value, storage, owner, { drafts: known, owners: knownOwners });
}

// Inverting a transfer is insufficient for an identical copy: the kept
// version existed before the action. Restore the exact ordering and stamps
// only while our one publication is still the entire current record.
function publishReviewedChange(storage: ComposerStorage, change: DraftChange, expected?: string) {
  const review: { expected?: string; published?: string } = { expected };
  let before: Required<DraftState> | undefined;
  const next = updateDrafts(storage, (disk, owners, retained) => {
    before = { drafts: disk, owners: new Map(owners), retained: retained.slice() };
    return change(disk, owners, retained);
  }, false, review);
  const prior = before;
  if (!next || !prior || !review.published) return null;
  return (driver: ComposerStorage) => !!updateDrafts(driver, (_disk, owners, retained) => {
    owners.clear();
    for (const [id, owner] of prior.owners) owners.set(id, owner);
    retained.splice(0, retained.length, ...prior.retained);
    return prior.drafts;
  }, false, { expected: review.published });
}

/** Move exactly one reviewed draft between the active slot and read-only
 * recovery in one publication. Neither direction can evict another draft.
 * The writer may reverse its own unchanged publication if the review ends. */
export function publishDraftTransfer(action: DraftTransfer, storage: ComposerStorage) {
  const draft = retainedDraft(action.draft);
  if (!draft || (action.kind !== 'keep' && action.kind !== 'restore')) return null;
  const { owner, text } = draft;
  const id = owner.sessionId;
  const chat = cleanTarget(action.chat, draftStorageKey(id));
  const keep = action.kind === 'keep';
  if (chat?.kind !== 'chat' || chat.createdAt <= 0 || sameQueueTarget(owner, chat) === keep) return null;
  const reviewed = action.reviewedVersions;
  return publishReviewedChange(storage, (disk, owners, retained) => {
    const versions = retained.filter(item => sameQueueTarget(item.owner, owner));
    if (reviewed === undefined) {
      if (versions.length > (keep ? 0 : 1)) return null;
    } else if (!Array.isArray(reviewed) || reviewed.length !== versions.length ||
        versions.some((version, n) => {
          const item = retainedDraft(reviewed[n]);
          return !item || !sameRetainedDraft(item, version);
        })) return null;
    const index = retained.findIndex(item => sameRetainedDraft(item, draft));
    const key = draftStorageKey(id);
    if (keep) {
      if (disk[key] !== text || !sameQueueTarget(owners.get(id), owner)) return null;
      if (index < 0) {
        if (retained.length >= MAX_RETAINED_DRAFTS) return null;
        retained.push(draft);
      }
      owners.delete(id);
      return clearDraftEntry(disk, key);
    }
    if (index < 0 || Object.hasOwn(disk, key) || Object.keys(disk).length >= MAX_DRAFT_ENTRIES) return null;
    retained.splice(index, 1);
    owners.set(id, owner);
    return setDraftEntry(disk, key, text);
  });
}

export interface RetainedReview {
  readonly index: number;
  readonly count: number;
  readonly draft: RetainedDraft;
}

export type RetainedRemoval = RetainedReview & { readonly confirming: true };

export interface ActiveReview {
  readonly editor: string | null;
  readonly id: string;
  readonly text: string;
  /** Absent on legacy drafts. Never infer an owner from a current chat. */
  readonly owner?: DraftOwner;
}

export type ActiveRemoval = ActiveReview & { readonly confirming: true; readonly retry?: RetainedDraft };

// A review exposes one frozen copy. Keep unrelated private bytes out of
// render state and reject stale selections, including adjacent revisions.
const reviewedImages = new WeakMap<RetainedReview | ActiveReview, string>();

export function reviewRetainedDraft(
  index = 0, previous?: RetainedReview, storage: ComposerStorage | null = defaultStorage(),
): RetainedReview | 'empty' | 'unavailable' {
  if (!storage || !Number.isInteger(index) || index < 0) return 'unavailable';
  try {
    const raw = storage.getItem(DRAFTS_STORAGE_KEY);
    if (previous && reviewedImages.get(previous) !== raw) return 'unavailable';
    const record = draftRecord(raw);
    if (!record) return 'unavailable';
    if (!record.retained && index === 0) return 'empty';
    const draft = record.retained?.[index];
    if (!raw || !draft || !record.retained) return 'unavailable';
    Object.freeze(draft.owner);
    const review = Object.freeze({ index, count: record.retained.length, draft: Object.freeze(draft) });
    reviewedImages.set(review, raw);
    return review;
  } catch {
    return 'unavailable';
  }
}

/** Enter a separate confirmation. Nothing is changed by this step. */
function confirmRemoval<T extends RetainedRemoval | ActiveRemoval>(
  review: RetainedReview | ActiveReview, removal: T, storage: ComposerStorage | null,
): T | null {
  const raw = reviewedImages.get(review);
  try {
    if (!raw || 'confirming' in review || storage?.getItem(DRAFTS_STORAGE_KEY) !== raw) return null;
    Object.freeze(removal);
    reviewedImages.set(removal, raw);
    return removal;
  } catch {
    return null;
  }
}

export function prepareRetainedRemoval(
  review: RetainedReview, storage: ComposerStorage | null = defaultStorage(),
): RetainedRemoval | null {
  return confirmRemoval(review, { ...review, confirming: true }, storage);
}

/** Consume the confirmation before queueing the guarded write. An abandoned
 * or failed operation cannot replay it, even on an unrevised legacy store. */
function claimRemoval(removal: RetainedRemoval | ActiveRemoval) {
  const raw = reviewedImages.get(removal);
  if (!raw || removal.confirming !== true) return null;
  reviewedImages.delete(removal);
  return raw;
}

export function claimRetainedRemoval(removal: RetainedRemoval) {
  const raw = claimRemoval(removal);
  if (!raw || !('draft' in removal)) return null;
  return (storage: ComposerStorage) => publishReviewedChange(storage, (disk, _owners, retained) => {
    const item = retained[removal.index];
    if (!item || !sameRetainedDraft(item, removal.draft)) return null;
    retained.splice(removal.index, 1);
    return { ...disk };
  }, raw);
}

/** Settings can check availability without reading any text into render
 * state. An existing editor does not need a free slot to update its draft. */
export function draftSlotsFull(needingSlot?: string, storage: ComposerStorage | null = defaultStorage()) {
  if (!storage) return false;
  try {
    const record = draftRecord(storage.getItem(DRAFTS_STORAGE_KEY));
    return !!record && Object.keys(record.drafts).length === MAX_DRAFT_ENTRIES &&
      (!needingSlot || !draftForSessionId(record.drafts, needingSlot));
  } catch {
    return false;
  }
}

/** No browsing. At capacity only, offer the oldest named draft outside
 * the current editor. Pending new-thread text is never eligible. */
export function reviewOldestActiveDraft(
  editor: string | null, storage: ComposerStorage | null = defaultStorage(),
): ActiveReview | 'available' | 'unavailable' {
  if (!storage || (editor !== null && (!editor || editor.trim() !== editor))) return 'unavailable';
  try {
    const raw = storage.getItem(DRAFTS_STORAGE_KEY);
    const record = draftRecord(raw);
    if (!record) return 'unavailable';
    const keys = Object.keys(record.drafts);
    if (keys.length < MAX_DRAFT_ENTRIES) return 'available';
    const key = keys.find(k => k !== NEW_THREAD_DRAFT_KEY && k !== draftStorageKey(editor));
    if (!key || !raw) return 'unavailable';
    const id = key.slice('session:'.length);
    if (key !== draftStorageKey(id) || id.length > 128 || id.includes('\0')) return 'unavailable';
    const owner = record.owners.get(id);
    if (owner) Object.freeze(owner);
    const review = Object.freeze({ editor, id, text: record.drafts[key], owner });
    reviewedImages.set(review, raw);
    return review;
  } catch {
    return 'unavailable';
  }
}

/** The only optional follow-up is to save the very editor for which the
 * user wants a slot. Include its exact bytes in the one-use confirmation. */
export function prepareActiveRemoval(
  review: ActiveReview, editor: string | null, retry?: RetainedDraft, storage: ComposerStorage | null = defaultStorage(),
): ActiveRemoval | null {
  if (review.editor !== editor || review.id === editor) return null;
  if (!retry) return confirmRemoval(review, { ...review, confirming: true }, storage);
  const copy = retainedDraft(retry);
  if (!copy || copy.owner.sessionId !== editor) return null;
  Object.freeze(copy.owner);
  return confirmRemoval(review, { ...review, confirming: true, retry: Object.freeze(copy) }, storage);
}

export function claimActiveRemoval(removal: ActiveRemoval) {
  const raw = claimRemoval(removal);
  if (!raw || !('editor' in removal)) return null;
  return (storage: ComposerStorage) => publishReviewedChange(storage, (disk, owners) => {
    const { id, retry, editor } = removal;
    const key = draftStorageKey(id);
    if (id === editor || disk[key] !== removal.text) return null;
    owners.delete(id);
    const next = clearDraftEntry(disk, key);
    if (!retry) return next;
    // Release and save in one publication. Never leave a hole for a
    // racing editor or lose the reviewed text if the new write fails.
    if (!editor || retry.owner.sessionId !== editor || draftForSessionId(disk, editor)) return null;
    owners.set(editor, retry.owner);
    return setDraftEntry(next, draftStorageKey(editor), retry.text);
  }, raw);
}

/** Called only after the exact chat move has been confirmed by the host. */
export function rebindSavedDraft(
  from: DraftOwner, to: DraftOwner, text: string, storage: ComposerStorage | null = defaultStorage(),
): boolean {
  const id = from.sessionId;
  if (!text || !validOwner(id, from) || !validOwner(id, to) ||
      to.createdAt !== from.createdAt || to.workspace === from.workspace) return false;
  return !!updateDrafts(storage, (disk, owners) => {
    if (draftForSessionId(disk, id) !== text || !sameQueueTarget(owners.get(id), from)) return null;
    owners.set(id, to);
    return { ...disk };
  }, false);
}

export function removeSavedDrafts(
  removed: ReadonlySet<string>, storage = defaultStorage(), known?: { drafts: DraftMap; owners: DraftOwners },
): boolean {
  return !!updateDrafts(storage, (disk, owners) => {
    for (const id of removed) {
      const owner = owners.get(id);
      if ((owner && !sameQueueTarget(owner, known?.owners.get(id))) ||
          (known && draftForSessionId(disk, id) !== draftForSessionId(known.drafts, id))) return null;
    }
    return clearSessionDrafts(disk, removed);
  });
}

/** Only retire the exact legacy text already copied into the workspace book. */
export function retireLegacyDraft(text: string, storage = defaultStorage()): boolean {
  return !!updateDrafts(storage, disk => disk.new === text ? clearDraftEntry(disk, NEW_THREAD_DRAFT_KEY) : null);
}

/** Persist drafts; returns false when storage is unavailable or throws. */
export function saveDrafts(
  drafts: DraftMap,
  storage: ComposerStorage | null = defaultStorage(),
): boolean {
  if (storage === null) return false;
  try {
    const current = draftRecord(storage.getItem(DRAFTS_STORAGE_KEY));
    if (storage.draftReceipt || !current || current.revision || current.owners.size || current.retained) return false;
    storage.setItem(DRAFTS_STORAGE_KEY, encodeDrafts(drafts));
    return true;
  } catch {
    return false;
  }
}

/** Match only named chats. In particular, a missing session identifier
 * must never translate to the pending new-thread bucket. */
export function clearSessionDrafts(drafts: DraftMap, removed: ReadonlySet<string>): DraftMap {
  let next = drafts;
  for (const key of Object.keys(drafts)) {
    if (!key.startsWith('session:') || !removed.has(key.slice('session:'.length))) continue;
    if (next === drafts) next = { ...drafts };
    delete next[key];
  }
  return next;
}

/** Remove one draft entry; returns the same map when nothing changed. */
export function clearDraftEntry(drafts: DraftMap, key: string): DraftMap {
  if (!Object.prototype.hasOwnProperty.call(drafts, key)) return drafts;
  const next: DraftMap = { ...drafts };
  delete next[key];
  return next;
}

/**
 * Set (or clear, for an empty value) one draft entry, returning a new map.
 * Invalid keys and oversized text are ignored, and the map keeps at most
 * [`MAX_DRAFT_ENTRIES`] entries with the written key as most recent.
 */
export function setDraftEntry(drafts: DraftMap, key: string, value: string): DraftMap {
  if (!isDraftKey(key) || isPrivateCommand(value)) return drafts;
  if (value.length === 0) return clearDraftEntry(drafts, key);
  if (value.length > MAX_DRAFT_LENGTH) return drafts;
  const next: DraftMap = {};
  for (const [existingKey, existingValue] of Object.entries(drafts)) {
    if (existingKey === key) continue;
    if (!isDraftKey(existingKey)) continue;
    if (existingValue.length === 0 || existingValue.length > MAX_DRAFT_LENGTH) continue;
    next[existingKey] = existingValue;
  }
  next[key] = value;
  const keys = Object.keys(next);
  const overflow = keys.length - MAX_DRAFT_ENTRIES;
  if (overflow > 0) {
    for (const oldKey of keys.slice(0, overflow)) delete next[oldKey];
  }
  return next;
}

/** Read the current draft for a session (empty string when none is saved). */
export function draftForSessionId(drafts: DraftMap, sessionId: string | null): string {
  return drafts[draftStorageKey(sessionId)] ?? '';
}

// ---------------------------------------------------------------------------
// Prompt history
// ---------------------------------------------------------------------------

/** Normalise + de-duplicate (consecutive) a list of prompts, newest first. */
export function cleanPromptHistory(prompts: readonly unknown[]): string[] {
  const result: string[] = [];
  for (const entry of prompts) {
    if (typeof entry !== 'string') continue;
    const prompt = entry.trim();
    if (prompt.length === 0 || prompt.length > MAX_HISTORY_PROMPT_LENGTH || isPrivateCommand(prompt)) continue;
    if (result.length > 0 && result[result.length - 1] === prompt) continue;
    result.push(prompt);
    if (result.length >= MAX_PROMPT_HISTORY) break;
  }
  return result;
}

/** Validate arbitrary parsed JSON into a newest-first prompt history. */
export function parsePromptHistory(raw: unknown): string[] {
  if (!isRecord(raw) || raw.version !== SCHEMA_VERSION || !Array.isArray(raw.prompts)) return [];
  return cleanPromptHistory(raw.prompts);
}

/** Load validated prompt history (empty on missing/corrupt values or errors). */
export function loadPromptHistory(
  storage: ComposerStorage | null = defaultStorage(),
): string[] {
  if (storage === null) return [];
  try {
    const raw = storage.getItem(PROMPT_HISTORY_STORAGE_KEY);
    if (raw === null || raw.trim().length === 0) return [];
    return parsePromptHistory(JSON.parse(raw) as unknown);
  } catch {
    return [];
  }
}

/** Persist prompt history; returns false when storage is unavailable or throws. */
export function savePromptHistory(
  prompts: readonly string[],
  storage: ComposerStorage | null = defaultStorage(),
): boolean {
  if (storage === null) return false;
  try {
    storage.setItem(
      PROMPT_HISTORY_STORAGE_KEY,
      JSON.stringify({ version: SCHEMA_VERSION, prompts: cleanPromptHistory(prompts) }),
    );
    return true;
  } catch {
    return false;
  }
}

/**
 * Record a successfully sent prompt: trimmed, empty/oversized ignored, newest
 * first, consecutive duplicates collapsed and capped at [`MAX_PROMPT_HISTORY`].
 */
export function recordPrompt(prompts: readonly string[], raw: string): string[] {
  const prompt = raw.trim();
  const cleaned = cleanPromptHistory(prompts);
  if (prompt.length === 0 || prompt.length > MAX_HISTORY_PROMPT_LENGTH || isPrivateCommand(prompt)) return cleaned;
  if (cleaned[0] === prompt) return cleaned;
  return [prompt, ...cleaned].slice(0, MAX_PROMPT_HISTORY);
}

/** True when the caret sits on the first line of `value` (including empty). */
export function caretOnFirstLine(value: string, caret: number): boolean {
  const position = Math.min(Math.max(Number.isFinite(caret) ? caret : 0, 0), value.length);
  return !value.slice(0, position).includes('\n');
}

/** True when the caret sits on the last line of `value` (including empty). */
export function caretOnLastLine(value: string, caret: number): boolean {
  const position = Math.min(Math.max(Number.isFinite(caret) ? caret : 0, 0), value.length);
  return !value.slice(position).includes('\n');
}

/**
 * Next history cursor for `direction` (0 = newest prompt). `null` means the
 * composer is showing the in-progress draft (not browsing history):
 *  * `older` from `null` enters at 0; it clamps at the oldest entry.
 *  * `newer` from `null` stays `null`; from 0 it restores the in-progress draft.
 */
export function historyStep(
  cursor: number | null,
  count: number,
  direction: HistoryDirection,
): number | null {
  if (count <= 0) return null;
  const clamped =
    cursor === null ? null : Math.min(Math.max(Math.trunc(cursor), 0), count - 1);
  if (direction === 'older') {
    return clamped === null ? 0 : Math.min(count - 1, clamped + 1);
  }
  if (clamped === null) return null;
  return clamped === 0 ? null : clamped - 1;
}
