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
/** Most recent per-session draft entries kept (oldest pruned first). */
export const MAX_DRAFT_ENTRIES = 20;
/** Longest prompt remembered in the recall history. */
export const MAX_HISTORY_PROMPT_LENGTH = 10_000;
/** Most recent prompts remembered (newest first). */
export const MAX_PROMPT_HISTORY = 50;

const SCHEMA_VERSION = 1;

export type DraftMap = Record<string, string>;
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

/**
 * Validate arbitrary parsed JSON into a draft map. Accepts only the versioned
 * `{ version: 1, drafts: {...} }` shape; unknown keys, non-string, empty and
 * oversized values are dropped, and only the newest entries are kept.
 */
export function parseDrafts(raw: unknown): DraftMap {
  if (!isRecord(raw) || raw.version !== SCHEMA_VERSION || !isRecord(raw.drafts)) return {};
  if ('revision' in raw && (typeof raw.revision !== 'string' || !DRAFT_REVISION.test(raw.revision))) return {};
  return cleanDrafts(raw.drafts);
}

/** Load validated drafts (empty on missing/corrupt values or storage errors). */
export function loadDrafts(storage: ComposerStorage | null = defaultStorage()): DraftMap {
  if (storage === null) return {};
  try {
    const raw = storage.getItem(DRAFTS_STORAGE_KEY);
    if (raw === null || raw.trim().length === 0) return {};
    return parseDrafts(JSON.parse(raw) as unknown);
  } catch {
    return {};
  }
}

function encodeDrafts(drafts: DraftMap, revision?: string) {
  return JSON.stringify({ version: SCHEMA_VERSION, drafts: cleanDrafts(drafts), revision });
}

/** A missing key or canonical legacy map has no revision. Never normalize
 * ambiguous bytes into an apparently empty, writable record. */
export function draftRecord(raw: string | null): { drafts: DraftMap; revision?: string } | null {
  if (raw === null) return { drafts: {} };
  try {
    const value: unknown = JSON.parse(raw);
    if (!isRecord(value)) return null;
    const revision = value.revision;
    if (revision !== undefined && (typeof revision !== 'string' || !DRAFT_REVISION.test(revision))) return null;
    const drafts = parseDrafts(value);
    return raw === encodeDrafts(drafts, revision) ? { drafts, revision } : null;
  } catch {
    return null;
  }
}

/** Never publish an editor's cached map. Check the current wire image again
 * before writing, and re-evaluate an ordinary edit at most once if it moved.
 * Separate storage calls are not atomic across processes. */
function updateDrafts(
  storage: ComposerStorage | null, change: (disk: DraftMap) => DraftMap | null, retry = true,
): DraftMap | null {
  if (!storage) return null;
  try {
    const raw = storage.getItem(DRAFTS_STORAGE_KEY);
    const record = draftRecord(raw);
    const receipt = storage.draftReceipt;
    if (!record || (receipt && !receipt.matches(raw))) return null;
    const disk = record.drafts;
    const next = change(disk);
    if (!next || next === disk) return next;
    if (record.revision && !receipt) return null;
    const revision = receipt && newDraftRevision();
    const encoded = encodeDrafts(next, revision);
    if (storage.getItem(DRAFTS_STORAGE_KEY) !== raw) return retry ? updateDrafts(storage, change, false) : null;
    storage.setItem(DRAFTS_STORAGE_KEY, encoded);
    if (revision) receipt?.written(encoded, revision);
    return storage.getItem(DRAFTS_STORAGE_KEY) === encoded ? next : null;
  } catch {
    return null;
  }
}

function changeSavedDraft(
  id: string, expected: string, value: string, storage: ComposerStorage | null, known?: DraftMap,
): DraftMap | null {
  if (!id || id.trim() !== id || value.length > MAX_DRAFT_LENGTH || isPrivateCommand(value)) return null;
  const key = draftStorageKey(id);
  return updateDrafts(storage, disk => {
    if (draftForSessionId(disk, id) !== expected) return null;
    if (expected === value) return disk;
    const next = setDraftEntry(disk, key, value);
    // Only ordinary typing may prune the oldest entry, and only when this
    // window knows its current contents. The pending bucket is never ours.
    for (const other of Object.keys(disk)) {
      if (other === key || next[other] === disk[other]) continue;
      if (other === NEW_THREAD_DRAFT_KEY || known?.[other] !== disk[other]) return null;
    }
    return draftForSessionId(next, id) === value ? next : null;
  }, !!known);
}

/** A delayed admission or an explicit recovery must not replace a newer
 * editor or evict another chat. Refuse malformed data without rewriting it. */
export function replaceSavedDraft(
  id: string, expected: string, value: string, storage: ComposerStorage | null = defaultStorage(),
): DraftMap | null {
  return changeSavedDraft(id, expected, value, storage);
}

export function saveNamedDraft(
  id: string, expected: string, value: string, known: DraftMap, storage: ComposerStorage | null = defaultStorage(),
): boolean {
  return !!changeSavedDraft(id, expected, value, storage, known);
}

export function removeSavedDrafts(removed: ReadonlySet<string>, storage = defaultStorage()): boolean {
  return !!updateDrafts(storage, disk => clearSessionDrafts(disk, removed));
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
    if (storage.draftReceipt || !current || current.revision) return false;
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
