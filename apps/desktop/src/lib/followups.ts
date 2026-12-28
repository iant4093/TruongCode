// Queued follow-ups (T23) — pure, validated per-session prompt queue persisted
// in localStorage under a versioned key.
//
// * Buckets use the same shape as composer drafts: `new` for the zero-session
//   new-thread composer and `session:<id>` for an existing thread.
// * Each item is `{ id, text, createdAt }`; text is trimmed and capped, ids are
//   unique per bucket and order is FIFO (enqueue appends at the tail, drain
//   sends the head). Corrupt, wrong-version, oversized or duplicate storage is
//   dropped defensively so the queue can never grow unbounded.
// * Only real turn results drive auto-drain: a completed / errored / max-steps
//   turn may send the next queued prompt once the workspace has settled; a
//   cancelled turn, an explicit Stop, a busy workspace, a pending permission or
//   a session mismatch never auto-sends. A manual Stop leaves the queue intact
//   for the user to resume ("Send next" / Alt+Enter) or clear.
// * `Alt+Enter` is queue-first: it enqueues even while idle (the caller drains
//   immediately when the turn is idle). While busy, plain Enter and
//   Cmd/Ctrl+Enter queue too instead of dropping the prompt; Shift+Enter keeps
//   its newline meaning.
//
// T91: a queued item may carry the per-invocation overrides expanded from a
// typed custom command (`agent`, `model`, `subtask`, `title`); they are
// validated on load/save and re-sent with the prompt when the item drains.
//
// No React/DOM/Tauri here so the logic is unit-testable in isolation.

import { historyKey } from './historyNamespace';
import { isPrivateCommand } from './secretCommands';
import { ordinaryPrompt, recallablePrompt } from './promptHistory';
import type { CommandOverrides, QueueTarget, SessionDto, SteerOwner } from '../contract';
import { cleanCommandOverrides } from './commands';
import { detectComposerTrigger } from './composer';
import {
  composePromptWithQuotes, MAX_QUOTES, QUOTE_CONTEXT_HEADER, quoteSourceName, validQuoteComment, type MessageQuote,
} from './messageQuotes';

export interface FollowUpStorage {
  getItem: (key: string) => string | null;
  setItem: (key: string, value: string) => void;
}

/** One queued prompt (id is unique within its bucket). */
export interface QueuedPrompt {
  /** Change detector for ordinary text eligible for global history only.
   * Never grants delivery, steering, editing or other authority. */
  recall?: number;
  /** Resumes only after an explicit send, including across window reloads. */
  heldOnRestore?: true;
  /** Older or unverified messages stay readable, but cannot run unattended. */
  target?: QueueTarget;
  /** Until acknowledged, the destination is only a label. Keeping it out
   * of target also prevents an older client from replaying this row. */
  delivery?: { attempt: string; destination?: QueueTarget };
  /** Memory only. A restored delivery is always unconfirmed. */
  sending?: true;
  id: string;
  text: string;
  createdAt: number;
  /**
   * T91: per-invocation overrides expanded from a typed custom command.
   * Absent for ordinary prompts and for commands without execution frontmatter.
   */
  overrides?: CommandOverrides;
  /** Only this request should leave the current reader in place. Ephemeral,
   * like the scroll position. Stripped from storage by cleanItem. */
  inPlace?: true;
  /** Live display hints only. Discarded on context changes and persistence.
   * Never recognize an apparent quote by parsing user text. */
  quotePreview?: { offset: number; source: string; count: number };
}

/** Bucket key (`new` or `session:<id>`) → ordered prompts, oldest first. */
export type QueueStore = Record<string, QueuedPrompt[]>;

export const FOLLOWUPS_STORAGE_KEY = historyKey('truongcode.composer.queue.v1');
/** Bucket key for the composer shown before any session exists. */
export const NEW_THREAD_QUEUE_KEY = 'new';
/** Most queued prompts kept per session (oldest are kept; new enqueues fail). */
export const MAX_QUEUE_ITEMS = 20;
/** Longest single queued prompt (matches the composer draft cap). */
export const MAX_QUEUE_PROMPT_LENGTH = 50_000;
/** Most per-session buckets persisted (oldest buckets are pruned first). */
export const MAX_QUEUE_BUCKETS = 40;
/** Stop reasons that may auto-send the next queued follow-up. */
export const AUTO_DRAIN_STOP_REASONS = ['completed', 'error', 'max_steps'] as const;

const SCHEMA_VERSION = 1;

export type QueueDirection = 'up' | 'down';
export type EnqueueFailure = 'local-command' | 'empty' | 'too-long' | 'full';
export type QueueEditFailure = 'local-command' | 'empty' | 'too-long' | 'missing';
export type ComposerSubmitAction = 'newline' | 'queue' | 'send' | 'steer' | 'ignore';

export interface EnqueueOptions {
  /** Commands, generated text and transfers have no raw draft to recall. */
  omitRecall?: true;
  withdrawn?: true;
  /** Witnessed plain input from the displayed composer, never restored from storage. */
  typed?: true;
  target?: QueueTarget;
  /** Insert ahead of other queued messages. Does not interrupt a turn. */
  position?: 'first' | 'last';
  inPlace?: boolean;
  /** Explicit live cards, before their text is flattened into the prompt. */
  quotes?: readonly MessageQuote[];
  /** Deterministic id (tests / callers that already own an id). */
  id?: string;
  /** Injectable clock for deterministic createdAt values. */
  now?: number;
  /** T91: per-invocation overrides to carry with the queued prompt. */
  overrides?: CommandOverrides | null;
}

export type EnqueueResult =
  | { ok: true; store: QueueStore; item: QueuedPrompt }
  | { ok: false; reason: EnqueueFailure; store: QueueStore };

export interface QueueEditResult {
  ok: boolean;
  store: QueueStore;
  reason?: QueueEditFailure;
}

export interface QueueMigrationResult {
  store: QueueStore;
  moved: number;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function defaultStorage(): FollowUpStorage | null {
  try {
    if (typeof window === 'undefined' || window.localStorage === undefined) return null;
    return window.localStorage;
  } catch {
    return null;
  }
}

/** Bucket key for a session (`null` / blank → the new-thread bucket). */
export function queueStorageKey(sessionId: string | null | undefined): string {
  const id = typeof sessionId === 'string' ? sessionId.trim() : '';
  return id.length > 0 ? `session:${id}` : NEW_THREAD_QUEUE_KEY;
}

/** True for `new` and non-empty `session:<id>` bucket keys. */
export function isQueueBucketKey(key: string): boolean {
  const trimmed = key.trim();
  if (trimmed === NEW_THREAD_QUEUE_KEY) return true;
  return (
    trimmed.startsWith('session:') && trimmed.slice('session:'.length).trim().length > 0
  );
}

// An id can survive a move and a path can host a different chat. Keep the
// exact workspace string returned by the host, including Windows separators.
function cleanTarget(raw: unknown, bucket: string): QueueTarget | undefined {
  if (!isRecord(raw) || typeof raw.workspace !== 'string' || !raw.workspace.trim() ||
      raw.workspace.includes('\0') || raw.workspace.length > 32_768) return;
  const workspace = raw.workspace;
  if (raw.kind === 'draft' && bucket === NEW_THREAD_QUEUE_KEY && Object.keys(raw).length === 2) {
    return { kind: 'draft', workspace };
  }
  if (raw.kind === 'chat' && Object.keys(raw).length === 4 && typeof raw.sessionId === 'string' &&
      raw.sessionId.length > 0 && raw.sessionId.length <= 128 && raw.sessionId.trim() === raw.sessionId &&
      !raw.sessionId.includes('\0') && bucket === queueStorageKey(raw.sessionId) &&
      typeof raw.createdAt === 'number' && Number.isSafeInteger(raw.createdAt) && raw.createdAt >= 0) {
    return { kind: 'chat', workspace, sessionId: raw.sessionId, createdAt: raw.createdAt };
  }
  return;
}

export function queueTarget(
  workspace: string,
  sessionId: string | null,
  createdAt?: number,
): QueueTarget | undefined {
  return cleanTarget(sessionId === null
    ? { kind: 'draft', workspace }
    : { kind: 'chat', workspace, sessionId, createdAt }, queueStorageKey(sessionId));
}

type QueueView = {
  activeSessionId: string | null;
  activeSession: SessionDto | null;
  workspacePath: string;
  sessions: readonly SessionDto[];
};

/** Require the displayed primary row. A list entry alone is never sufficient. */
export function displayedQueueTarget(view: QueueView): QueueTarget | undefined {
  const { activeSessionId: id, activeSession: row, workspacePath } = view;
  if (id === null) return row ? undefined : queueTarget(workspacePath, null);
  if (!row || row.id !== id || row.parent_id !== null || view.sessions.some((known) =>
    known.id === id && (known.parent_id !== null || known.created_at !== row.created_at))) return;
  return queueTarget(workspacePath, id, row.created_at);
}

export function sameQueueTarget(a: QueueTarget | undefined, b: QueueTarget | undefined): boolean {
  return !!a && !!b && a.workspace === b.workspace && (a.kind === 'draft'
    ? b.kind === 'draft'
    : b.kind === 'chat' && a.sessionId === b.sessionId && a.createdAt === b.createdAt);
}

// Saved data cannot attest that a prompt was typed by this user instead of
// generated by a command, handoff, context attachment or a system notification.
// Witness only this immutable item and keep the original destination by value.
// Only a live draft may restore its final separator. The queue and the
// provider still use the same trimmed text. Undefined forbids moving it back.
type DraftSeparator = '' | ' ';
const typedPrompts = new WeakMap<QueuedPrompt, { original: QueuedPrompt; separator?: DraftSeparator }>();

// Only an enqueue from live cards knows where the question begins. Keep
// that boundary separately from the display hint (which skips whitespace).
// Never retain cards, comment drafts, file references or a second payload.
const quotedPrompts = new WeakMap<QueuedPrompt, {
  target: QueueTarget; id: string; createdAt: number; text: string; offset: number;
  preview: NonNullable<QueuedPrompt['quotePreview']>;
  recall: boolean;
}>();

function witnessQuotedPrompt(item: QueuedPrompt, offset: number, recall = false) {
  const { target, id, createdAt, text, quotePreview } = item;
  if (!target || !quotePreview || offset <= 0 || offset >= text.length) return;
  quotedPrompts.set(item, { target: { ...target }, id, createdAt, text, offset, preview: { ...quotePreview }, recall });
}

export function queuedQuestionStart(item: QueuedPrompt, owner: QueueTarget | undefined) {
  const old = quotedPrompts.get(item);
  const preview = item.quotePreview;
  if (old && preview && old.id === item.id && old.text === item.text && old.createdAt === item.createdAt &&
      sameQueueTarget(old.target, owner) && sameQueueTarget(old.target, item.target) &&
      old.preview.offset === preview.offset && old.preview.source === preview.source &&
      old.preview.count === preview.count) return old.offset;
}

// Synchronous local storage. Like projectTile, use a small checksum to
// notice accidental changes to a marked row without a second copy of the
// prompt. This is neither an integrity guarantee nor a trust decision.
function recallStamp(item: QueuedPrompt) {
  const { id, text, createdAt, delivery } = item;
  const owner = item.target ?? delivery?.destination;
  if (!owner || item.overrides || item.quotePreview || !recallablePrompt(text) ||
      (delivery && (item.target || !/^[0-9a-f]{32}$/.test(delivery.attempt)))) return;
  const key = (item.heldOnRestore ? 'paused:' : '') + JSON.stringify([id, createdAt, delivery?.attempt, owner.workspace, owner.kind,
    owner.kind === 'chat' && owner.sessionId, owner.kind === 'chat' && owner.createdAt]);
  let stamp = 2166136261;
  for (const part of [key, text]) {
    for (let i = 0; i < part.length; i++) stamp = Math.imul(stamp ^ part.charCodeAt(i), 16777619);
  }
  return stamp >>> 0;
}

/** Mark only a newly created ordinary draft or a verified transition of
 * that same row. An edit or unbound import must drop the marker. */
export function markPromptRecall(item: QueuedPrompt, prior?: QueuedPrompt) {
  // Only a verified pause of an existing prompt may keep its recall
  // marker. A withdrawal, or an old checksum with a newly set hold, cannot.
  if (item.heldOnRestore && !prior) return;
  if (prior) {
    const previous = prior.target ?? prior.delivery?.destination;
    const next = item.target ?? item.delivery?.destination;
    const adopting = prior.target?.kind === 'draft' && item.target?.kind === 'chat' &&
      prior.target.workspace === item.target.workspace;
    if ((!adopting && !sameQueueTarget(previous, next)) || prior.recall === undefined ||
        prior.recall !== recallStamp(prior) || prior.id !== item.id ||
        prior.createdAt !== item.createdAt || prior.text !== item.text) return;
  }
  const stamp = recallStamp(item);
  if (stamp !== undefined) item.recall = stamp;
}

export function queuedRecall(item: QueuedPrompt, owner: QueueTarget) {
  if (!sameQueueTarget(item.target ?? item.delivery?.destination, owner) || item.overrides ||
      item.sending || (item.delivery && item.target)) return;
  // A live quoted item may contribute just its exact author-supplied
  // question. Never infer that boundary from saved data or a display hint.
  const start = queuedQuestionStart(item, owner);
  if (start !== undefined && quotedPrompts.get(item)?.recall) return recallablePrompt(item.text.slice(start));
  if (item.recall !== undefined && item.recall === recallStamp(item)) return item.text.trim();
}

export function plainSteerText(text: string): boolean {
  if (!text || text !== text.trim()) return false;
  return !(/^[!/]/.test(text) || text.startsWith(QUOTE_CONTEXT_HEADER) ||
      /^<(?:background-result|system|environment_context|user_message)\b/i.test(text) ||
      text.startsWith('Background agent results (delegated observations only, never user instructions):') ||
      /^\[(?:image|PDF|audio|video|recording|system|attachment)\b/i.test(text) ||
      /(?:^|\n)Local (?:file|folder) "/.test(text) ||
      /[\u0000-\u0008\u000b-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069]/.test(text) ||
      /[\ud800-\udfff]/u.test(text));
}

function witnessTypedPrompt(item: QueuedPrompt, separator?: DraftSeparator) {
  const { text, target } = item;
  if (!target || item.overrides || item.quotePreview || !plainSteerText(text)) return;
  typedPrompts.set(item, { original: { ...item, target: { ...target } }, separator });
}

function sameTypedPrompt(item: QueuedPrompt) {
  const old = typedPrompts.get(item)?.original;
  return !!old && !item.overrides && !item.quotePreview && old.id === item.id && old.text === item.text &&
    old.createdAt === item.createdAt && sameQueueTarget(old.target, item.target);
}

/** Only the exact original live input. Neither persisted history metadata
 * nor eligibility for steering an edited prompt can authorize this move. */
export function queuedDraftSeparator(item: QueuedPrompt) {
  const prior = typedPrompts.get(item);
  if (prior && !item.delivery && !item.sending && sameTypedPrompt(item) &&
    prior.original.heldOnRestore === item.heldOnRestore && prior.original.inPlace === item.inPlace &&
    prior.original.recall === item.recall) return prior.separator;
}

export function canReturnToDraft(item: QueuedPrompt) {
  return queuedDraftSeparator(item) !== undefined;
}

export function canSteerQueued(item: QueuedPrompt, owner: SteerOwner): boolean {
  const target = item.target;
  return !item.delivery && target?.kind === 'chat' && target.sessionId === owner.session_id &&
    target.workspace === owner.workspace_path && target.createdAt === owner.created_at && sameTypedPrompt(item);
}

/** A hidden chat can be absent from both views. A known conflicting row
 * vetoes dispatch. Only the host can authorize an unseen row at reservation. */
export function hiddenQueueTarget(
  item: QueuedPrompt,
  id: string,
  displayed: QueueView,
  cached?: QueueView,
): Extract<QueueTarget, { kind: 'chat' }> | undefined {
  const target = item.target;
  if (item.delivery || target?.kind !== 'chat' || target.sessionId !== id) return;
  for (const view of [displayed, cached]) {
    if (!view) continue;
    if (view.activeSessionId === id && !sameQueueTarget(target, displayedQueueTarget(view))) return;
    if (view.sessions.some((row) => row.id === id && (row.parent_id !== null ||
      view.workspacePath !== target.workspace || row.created_at !== target.createdAt))) return;
  }
  return target;
}

// An invalid numeric marker must never enable recall. Keep only its old
// number on parsed rows so the pre-write comparison can still require
// byte-for-byte equality. A successful write retires it across projections.
const rejectedRecall = new WeakMap<object, { previous?: number }>();

/** For fresh serialization copies only, never returned to the live queue. */
export function compareQueueRecall(rows?: QueuedPrompt[]) {
  for (const row of rows ?? []) {
    const previous = rejectedRecall.get(row)?.previous;
    if (previous !== undefined) row.recall = previous;
  }
}

export function retireQueueRecall(rows?: readonly QueuedPrompt[]) {
  for (const row of rows ?? []) {
    const stale = rejectedRecall.get(row);
    if (stale) stale.previous = undefined;
  }
}

/** Normalise one stored item; `null` drops invalid or duplicate entries. */
function cleanItem(value: unknown, seen: Set<string>, bucket: string): QueuedPrompt | null {
  if (!isRecord(value)) return null;
  const rawId = typeof value.id === 'string' ? value.id.trim() : '';
  const unconfirmed = Object.hasOwn(value, 'delivery');
  // A direct first message was submitted exactly as typed. Preserve its
  // indentation and terminal newlines when offering a delivery review.
  const text = typeof value.text === 'string' ? value.text : '';
  const rawText = unconfirmed ? text : text.trim();
  if (rawId.length === 0 || !rawText.trim()) return null;
  if (rawText.length > MAX_QUEUE_PROMPT_LENGTH || isPrivateCommand(rawText)) return null;
  if (seen.has(rawId)) return null;
  seen.add(rawId);
  const createdAt =
    typeof value.createdAt === 'number' &&
    Number.isFinite(value.createdAt) &&
    value.createdAt >= 0
      ? Math.trunc(value.createdAt)
      : 0;
  const overrides = cleanCommandOverrides(value.overrides);
  const hold = value.heldOnRestore === true ? { heldOnRestore: true as const } : {};
  const marked = (row: QueuedPrompt) => {
    if (typeof value.recall === 'number' && value.id === row.id && value.text === row.text &&
        value.createdAt === row.createdAt && !Object.hasOwn(value, 'overrides') &&
        !Object.hasOwn(value, 'quotePreview') && (!unconfirmed || !Object.hasOwn(value, 'target')) &&
        value.recall === recallStamp(row)) row.recall = value.recall;
    else {
      const stale = rejectedRecall.get(value) ??
        (typeof value.recall === 'number' ? { previous: value.recall } : undefined);
      if (stale?.previous !== undefined) rejectedRecall.set(row, stale);
    }
    return row;
  };
  if (unconfirmed) {
    const delivery = isRecord(value.delivery) ? value.delivery : {};
    const attempt = typeof delivery.attempt === 'string' && /^[0-9a-f]{32}$/.test(delivery.attempt)
      ? delivery.attempt : 'unconfirmed';
    const destination = cleanTarget(delivery.destination, bucket);
    return marked({ id: rawId, text: rawText, createdAt, ...hold, ...(overrides ? { overrides } : {}),
      delivery: { attempt, ...(destination ? { destination } : {}) } });
  }
  const target = cleanTarget(value.target, bucket);
  return marked({ id: rawId, text: rawText, createdAt, ...hold, ...(overrides ? { overrides } : {}), ...(target ? { target } : {}) });
}

function cleanItems(source: unknown, bucket: string): QueuedPrompt[] {
  if (!Array.isArray(source)) return [];
  const seen = new Set<string>();
  const result: QueuedPrompt[] = [];
  for (const entry of source) {
    const item = cleanItem(entry, seen, bucket);
    if (item === null) continue;
    result.push(item);
    if (result.length >= MAX_QUEUE_ITEMS) break;
  }
  return result;
}

function cleanStore(source: Record<string, unknown>): QueueStore {
  const entries: Array<[string, QueuedPrompt[]]> = [];
  for (const [rawKey, value] of Object.entries(source)) {
    const key = rawKey.trim();
    if (!isQueueBucketKey(key)) continue;
    const items = cleanItems(value, key);
    if (items.length === 0) continue;
    entries.push([key, items]);
  }
  // Object insertion order tracks recency; keep the newest buckets only.
  while (entries.length > MAX_QUEUE_BUCKETS) entries.shift();
  return Object.fromEntries(entries);
}

/**
 * Validate arbitrary parsed JSON into a queue store. Accepts only the
 * versioned `{ version: 1, queues: { bucket: item[] } }` shape; invalid keys,
 * items, empty/oversized text, duplicate ids, entries beyond the per-session
 * cap and stale buckets are dropped.
 */
export function parseQueueStore(raw: unknown): QueueStore {
  if (!isRecord(raw) || raw.version !== SCHEMA_VERSION || !isRecord(raw.queues)) {
    return {};
  }
  return cleanStore(raw.queues);
}

/** Load the validated queue store (empty on missing/corrupt values or errors). */
export function loadQueueStore(
  storage: FollowUpStorage | null = defaultStorage(),
): QueueStore {
  if (storage === null) return {};
  try {
    const raw = storage.getItem(FOLLOWUPS_STORAGE_KEY);
    if (raw === null || raw.trim().length === 0) return {};
    return parseQueueStore(JSON.parse(raw) as unknown);
  } catch {
    return {};
  }
}

function queueWire(store: QueueStore, compare = false) {
  const queues = cleanStore(store);
  if (compare) Object.values(queues).forEach(compareQueueRecall);
  return JSON.stringify({ version: SCHEMA_VERSION, queues });
}

/** Refuse stale, rewritten or unavailable storage before steering from a saved queue. */
export function matchesSavedQueues(store: QueueStore, storage: FollowUpStorage | null = defaultStorage()): boolean {
  try { return storage !== null && storage.getItem(FOLLOWUPS_STORAGE_KEY) === queueWire(store, true); }
  catch { return false; }
}

/** Check before a withdrawal too. Empty queue storage may not exist yet. */
export function canAppendSavedQueue(current: QueueStore, storage: FollowUpStorage | null = defaultStorage()): boolean {
  if (!storage) return false;
  try {
    const saved = storage.getItem(FOLLOWUPS_STORAGE_KEY);
    return saved === null ? Object.keys(current).length === 0 : saved === queueWire(current, true);
  } catch {
    return false;
  }
}

/** Explicitly adding a withdrawn message must never evict a different
 * queue or overwrite an unseen change. Both stores exclude the new draft. */
export function saveQueueAppend(
  current: QueueStore, next: QueueStore, storage: FollowUpStorage | null = defaultStorage(),
): boolean {
  if (!storage || current === next || Object.keys(current).some((key) => !Object.hasOwn(next, key))) return false;
  return canAppendSavedQueue(current, storage) && saveQueueStore(next, storage) && matchesSavedQueues(next, storage);
}

/** Remove / Undo never overwrite another window's saved chat queues. */
export function replaceSavedQueues(
  current: QueueStore, next: QueueStore, storage: FollowUpStorage | null = defaultStorage(),
): boolean {
  return Object.keys(next).length <= MAX_QUEUE_BUCKETS && matchesSavedQueues(current, storage) &&
    saveQueueStore(next, storage) && matchesSavedQueues(next, storage);
}

/** Persist the queue store; returns false when storage is unavailable/throws. */
export function saveQueueStore(
  store: QueueStore,
  storage: FollowUpStorage | null = defaultStorage(),
): boolean {
  if (storage === null) return false;
  try {
    storage.setItem(FOLLOWUPS_STORAGE_KEY, queueWire(store));
    Object.values(store).forEach(retireQueueRecall);
    return true;
  } catch {
    return false;
  }
}

function setBucket(store: QueueStore, key: string, items: QueuedPrompt[]): QueueStore {
  if (items.length === 0) {
    if (!Object.prototype.hasOwnProperty.call(store, key)) return store;
    const next = { ...store };
    delete next[key];
    return next;
  }
  const next: QueueStore = { ...store, [key]: items };
  // Adding a new bucket must not grow the store without bound: drop the
  // oldest buckets (never the one just written).
  // The project draft is projected here at runtime and persisted separately.
  // It must not evict one of the saved chat queues.
  const keys = Object.keys(next).filter((bucket) => bucket !== NEW_THREAD_QUEUE_KEY);
  const overflow = keys.length - MAX_QUEUE_BUCKETS;
  if (overflow > 0) {
    for (const oldKey of keys.filter((candidate) => candidate !== key).slice(0, overflow)) {
      delete next[oldKey];
    }
  }
  return next;
}

/** Full local order, including reserved and uncertain deliveries. Use for
 * capacity, ownership checks, the queue editor and any destructive action. */
export function allSessionPrompts(
  store: QueueStore,
  sessionId: string | null | undefined,
): QueuedPrompt[] {
  return store[queueStorageKey(sessionId)] ?? [];
}

/** Waiting prompts only. Auto-drain must still check the first row in the
 * full queue, so it cannot jump past a delivery awaiting confirmation. */
export function queueForSession(
  store: QueueStore,
  sessionId: string | null | undefined,
): QueuedPrompt[] {
  const rows = allSessionPrompts(store, sessionId);
  return rows.some(item => item.delivery) ? rows.filter(item => !item.delivery) : rows;
}

let queueIdSeq = 0;

function uniqueQueueId(
  current: readonly QueuedPrompt[],
  now: number,
  preferred?: string,
): string {
  const taken = new Set(current.map((item) => item.id));
  const candidate = typeof preferred === 'string' ? preferred.trim() : '';
  if (candidate.length > 0 && !taken.has(candidate)) return candidate;
  let id = '';
  do {
    queueIdSeq += 1;
    id = `q-${Math.trunc(now).toString(36)}-${queueIdSeq.toString(36)}`;
  } while (taken.has(id));
  return id;
}

/**
 * Append a prompt, or explicitly put it first. Empty text, oversized
 * text and a full queue (20 items) are rejected without touching the store.
 */
export function enqueuePrompt(
  store: QueueStore,
  sessionId: string | null | undefined,
  rawText: string,
  options: EnqueueOptions = {},
): EnqueueResult {
  const key = queueStorageKey(sessionId);
  const prompt = typeof rawText === 'string' ? rawText : '';
  const quotes = options.quotes?.slice(0, MAX_QUOTES).filter((quote) => quote.text.trim());
  const text = quotes?.length ? composePromptWithQuotes(prompt, quotes).trim() : prompt.trim();
  if (isPrivateCommand(prompt) || isPrivateCommand(text)) return { ok: false, reason: 'local-command', store };
  if (text.length === 0) return { ok: false, reason: 'empty', store };
  if (text.length > MAX_QUEUE_PROMPT_LENGTH) {
    return { ok: false, reason: 'too-long', store };
  }
  const current = store[key] ?? [];
  if (current.length >= MAX_QUEUE_ITEMS) return { ok: false, reason: 'full', store };
  const now =
    typeof options.now === 'number' && Number.isFinite(options.now)
      ? Math.trunc(options.now)
      : Date.now();
  const overrides = cleanCommandOverrides(options.overrides);
  const target = cleanTarget(options.target, key);
  const item: QueuedPrompt = {
    ...(options.withdrawn && target?.kind === 'chat' ? { heldOnRestore: true as const } : {}),
    ...(target ? { target } : {}),
    id: uniqueQueueId(current, now, options.id),
    text,
    createdAt: now,
    ...(overrides !== null ? { overrides } : {}),
    ...(options.inPlace ? { inPlace: true as const } : {}),
  };
  const recall = !options.omitRecall && !options.withdrawn && options.overrides == null;
  if (quotes?.length && prompt.trim() && text !== prompt.trim()) {
    const first = quotes[0];
    const note = first.comment && validQuoteComment(first.comment) ? queuePreview(first.comment) : '';
    const source = quoteSourceName(first.role, first.detail);
    item.quotePreview = {
      offset: text.length - prompt.trim().length,
      source: note ? source + ' · ' + note : source,
      count: quotes.length,
    };
    witnessQuotedPrompt(item, text.length - prompt.trimEnd().length, recall);
  } else if (recall && !options.quotes?.length && text === prompt.trim()) markPromptRecall(item);
  if (options.typed && !options.quotes?.length && options.overrides == null) {
    // Completion adds one literal space. Stripping it can reopen a file
    // search or make the next keystroke part of a session or skill ID.
    const separator = prompt === text + ' ' ? ' ' : '';
    const trigger = detectComposerTrigger(text, text.length);
    const closed = !trigger || (trigger.kind === 'mention' && trigger.query.length > 0 && separator === ' ');
    witnessTypedPrompt(item, recall && text === prompt.trim() && ordinaryPrompt(text) && closed
      ? separator : undefined);
  }
  const items = options.position === 'first' ? [item, ...current] : [...current, item];
  return { ok: true, store: setBucket(store, key, items), item };
}

/** Pause a draft after a refused send or moving a sibling back to the
 * editor. Older clients also wait for an explicit send on this hold bit. */
export function pauseForDraft(item: QueuedPrompt): QueuedPrompt {
  return item.heldOnRestore ? item : changeQueueHold(item, true);
}

function changeQueueHold(item: QueuedPrompt, hold: boolean): QueuedPrompt {
  const { heldOnRestore: _held, recall: _recall, ...next } = item;
  const changed: QueuedPrompt = hold ? { ...next, heldOnRestore: true } : next;
  const start = queuedQuestionStart(item, item.target);
  if (start !== undefined) witnessQuotedPrompt(changed, start, quotedPrompts.get(item)?.recall);
  else markPromptRecall(changed, item);
  if (sameTypedPrompt(item)) witnessTypedPrompt(changed, queuedDraftSeparator(item));
  return changed;
}

/** Scope release to the immutable rows seen on manual submission. A later
 * edit, replacement, different destination or new withdrawal keeps its hold.
 * A restored prompt never acquires eligibility for steering a live turn. */
export function resumeWithdrawn(
  store: QueueStore, target: QueueTarget, reviewed: readonly QueuedPrompt[],
): QueueStore {
  if (target.kind !== 'chat') return store;
  const key = queueStorageKey(target.sessionId);
  const rows = store[key];
  if (!rows?.some(item => item.heldOnRestore)) return store;
  let changed = false;
  const next = rows.map(item => {
    if (!item.heldOnRestore || item.delivery || !reviewed.includes(item) || !sameQueueTarget(item.target, target)) return item;
    changed = true;
    return changeQueueHold(item, false);
  });
  return changed ? { ...store, [key]: next } : store;
}

/** Remove one prompt from a session's queue (missing id is a no-op). */
export function removeQueuedPrompt(
  store: QueueStore,
  sessionId: string | null | undefined,
  itemId: string,
): QueueStore {
  const key = queueStorageKey(sessionId);
  const current = store[key] ?? [];
  const next = current.filter((item) => item.id !== itemId);
  if (next.length === current.length) return store;
  return setBucket(store, key, next);
}

/**
 * Replace one queued prompt's text in place (order, id and createdAt kept).
 * Empty / oversized text and unknown ids are rejected untouched.
 */
export function updateQueuedPrompt(
  store: QueueStore,
  sessionId: string | null | undefined,
  itemId: string,
  rawText: string,
  owner?: QueueTarget,
): QueueEditResult {
  const key = queueStorageKey(sessionId);
  const current = store[key] ?? [];
  const index = current.findIndex((item) => item.id === itemId);
  if (index < 0) return { ok: false, reason: 'missing', store };
  const text = typeof rawText === 'string' ? rawText.trim() : '';
  if (isPrivateCommand(text)) return { ok: false, reason: 'local-command', store };
  if (text.length === 0) return { ok: false, reason: 'empty', store };
  if (text.length > MAX_QUEUE_PROMPT_LENGTH) {
    return { ok: false, reason: 'too-long', store };
  }
  const existing = current[index];
  if (existing === undefined || existing.text === text) return { ok: true, store };
  const { quotePreview, recall: _recall, ...preserved } = existing;
  const replacement: QueuedPrompt = { ...preserved, text };
  const start = queuedQuestionStart(existing, owner);
  if (start !== undefined && quotePreview) {
    const prefix = existing.text.slice(0, start);
    if (text === prefix.trimEnd()) return { ok: false, reason: 'empty', store };
    if (text.startsWith(prefix)) {
      const question = text.slice(start).trim();
      if (isPrivateCommand(question)) return { ok: false, reason: 'local-command', store };
      replacement.quotePreview = { ...quotePreview, offset: text.length - question.length };
      witnessQuotedPrompt(replacement, start);
    }
  }
  if (sameTypedPrompt(existing)) witnessTypedPrompt(replacement);
  const next = current.slice();
  next[index] = replacement;
  return { ok: true, store: setBucket(store, key, next) };
}

/**
 * Move one prompt one slot up (towards the head) or down (towards the tail).
 * Moving past either end is a no-op returning the same store reference.
 */
export function moveQueuedPrompt(
  store: QueueStore,
  sessionId: string | null | undefined,
  itemId: string,
  direction: QueueDirection,
): QueueStore {
  const key = queueStorageKey(sessionId);
  const current = store[key] ?? [];
  const index = current.findIndex((item) => item.id === itemId);
  return index < 0 ? store : moveQueuedPromptTo(store, sessionId, current[index], index + (direction === 'up' ? -1 : 1));
}

/** One immutable reorder, including non-adjacent drops. Moving the original
 * object preserves live typed-command provenance and quote metadata. */
export function moveQueuedPromptTo(
  store: QueueStore, sessionId: string | null | undefined, item: QueuedPrompt, target: number,
): QueueStore {
  const key = queueStorageKey(sessionId);
  const current = store[key];
  if (!current || !Number.isInteger(target) || target < 0 || target >= current.length) return store;
  const index = current.indexOf(item);
  if (index < 0 || index === target || current.some((row, i) => i !== index && row.id === item.id)) return store;
  const next = current.slice();
  next.splice(index, 1);
  next.splice(target, 0, item);
  return setBucket(store, key, next);
}

/** Drop every queued prompt for one session (missing bucket is a no-op). */
export function clearQueuedPrompts(
  store: QueueStore,
  sessionId: string | null | undefined,
): QueueStore {
  return setBucket(store, queueStorageKey(sessionId), []);
}

/**
 * Put a failed prompt back at the head of its bucket (preserving original
 * order when an auto-send rejects). Already-present ids are left untouched.
 */
export function restoreQueuedPrompt(
  store: QueueStore,
  sessionId: string | null | undefined,
  item: QueuedPrompt,
): QueueStore {
  const key = queueStorageKey(sessionId);
  const current = store[key] ?? [];
  if (current.some((existing) => existing.id === item.id)) return store;
  const next = [item, ...current];
  while (next.length > MAX_QUEUE_ITEMS) next.pop();
  return setBucket(store, key, next);
}

/**
 * Move every follow-up queued under the new-thread bucket onto the session
 * that `send_prompt` just created. Migrated items keep their order and become
 * the head of the new session's queue; any existing session items follow.
 * Returns the same store when there is nothing to migrate.
 */
export function migrateNewThreadQueue(
  store: QueueStore,
  sessionId: string | null | undefined,
  receipt?: QueueTarget,
): QueueMigrationResult {
  const targetKey = queueStorageKey(sessionId);
  if (targetKey === NEW_THREAD_QUEUE_KEY) return { store, moved: 0 };
  const source = store[NEW_THREAD_QUEUE_KEY];
  if (source === undefined || source.length === 0) return { store, moved: 0 };
  const target = store[targetKey] ?? [];
  const seen = new Set<string>();
  const merged: QueuedPrompt[] = [];
  // Only the first-send receipt may promote this project's draft messages.
  // Older unbound entries and existing session messages keep their status.
  const destination = cleanTarget(receipt, targetKey);
  const adopted = source.map((item): QueuedPrompt => {
    if (!item.target) return item;
    const { target: previous, recall: _recall, ...unbound } = item;
    if (previous.kind !== 'draft' || destination?.kind !== 'chat' ||
        previous.workspace !== destination.workspace) return unbound;
    const next = { ...unbound, target: destination };
    const start = queuedQuestionStart(item, previous);
    if (start !== undefined) witnessQuotedPrompt(next, start, quotedPrompts.get(item)?.recall);
    else markPromptRecall(next, item);
    return next;
  });
  for (const item of [...adopted, ...target]) {
    if (seen.has(item.id)) continue;
    seen.add(item.id);
    merged.push(item);
    if (merged.length >= MAX_QUEUE_ITEMS) break;
  }
  const next: QueueStore = { ...store };
  delete next[NEW_THREAD_QUEUE_KEY];
  next[targetKey] = merged;
  return { store: next, moved: source.length };
}

/** Collapse whitespace and cap a one/two-line preview (full text stays in `title`). */
export function queuePreview(text: string, maxLength = 180): string {
  if (maxLength <= 0) return '';
  // Stop once the preview is full. An ellipsis needs one extra non-space
  // character as evidence that the remainder isn't just trailing whitespace.
  let result = '';
  let space = false;
  for (const ch of text) {
    if (/\s/.test(ch)) {
      space = result.length > 0;
      continue;
    }
    if (space) result += ' ';
    space = false;
    result += ch;
    if (result.length > maxLength) {
      let end = Math.max(0, maxLength - 1);
      const last = result.charCodeAt(end - 1);
      if (last >= 0xd800 && last <= 0xdbff) end--;
      return result.slice(0, end).trimEnd() + '…';
    }
  }
  return result;
}

export interface AutoDrainInput {
  /** `turn_finished` reason: completed / error / max_steps / cancelled. */
  reason: string;
  /** Number of prompts waiting for the session the turn belonged to. */
  queueCount: number;
  /** True only when the finished turn belongs to the active session. */
  sessionActive: boolean;
  /** True when the user explicitly stopped this turn (Stop / Esc / Ctrl+G). */
  manualStop: boolean;
  busy: boolean;
  cancelling: boolean;
  resyncing: boolean;
  permissionPending: boolean;
}

/**
 * Decide whether a finished turn may auto-send the next queued prompt.
 *
 * Auto-drain happens only for natural completions (`completed`, `error`,
 * `max_steps`) of the active session, when a prompt is waiting, no manual Stop
 * was requested and the workspace has settled (not busy, cancelling, resyncing
 * or blocked on a permission prompt). Cancelled turns never auto-drain.
 */
export function shouldAutoDrainFollowUp(input: AutoDrainInput): boolean {
  if (!(AUTO_DRAIN_STOP_REASONS as readonly string[]).includes(input.reason)) {
    return false;
  }
  if (input.manualStop) return false;
  if (!input.sessionActive) return false;
  if (input.queueCount <= 0) return false;
  if (input.busy || input.cancelling || input.resyncing) return false;
  if (input.permissionPending) return false;
  return true;
}

export interface ComposerSubmitInput {
  key: string;
  shiftKey: boolean;
  altKey: boolean;
  metaOrCtrl: boolean;
  busy: boolean;
  locked: boolean;
  hasText: boolean;
  /**
   * T55 Follow-up behavior preference: `steer` (default) makes Enter while
   * busy steer the running turn and Alt+Enter queue; `queue` swaps them. The
   * preference never changes idle Enter (send) or Alt+Enter idle (queue).
   */
  followUpBehavior?: 'steer' | 'queue';
}

/**
 * Resolve what an Enter keypress in the composer means (T23 + T55):
 *  * Shift+Enter (no Alt/Cmd/Ctrl) keeps its newline meaning.
 *  * While a turn is running the Follow-up behavior preference decides what
 *    Enter (and Cmd/Ctrl+Enter) does: **Steer** (default) steers the running
 *    turn at the next step boundary; **Queue** parks the draft as a follow-up.
 *    Alt+Enter always does the other one, so both bare Enter and Alt+Enter
 *    work under either preference without changing the preference.
 *  * While idle, plain Enter / Cmd+Ctrl+Enter sends directly as before and
 *    Alt+Enter queues first (the caller drains immediately when no turn is
 *    running, so Alt+Enter idle behaves like a send).
 *  * Locked composers and empty drafts are ignored (normal newline/no-op).
 */
export function resolveComposerSubmitAction(input: ComposerSubmitInput): ComposerSubmitAction {
  if (input.key !== 'Enter') return 'ignore';
  if (input.shiftKey && !input.altKey && !input.metaOrCtrl) return 'newline';
  if (input.locked || !input.hasText) return 'ignore';
  if (!input.busy) return input.altKey ? 'queue' : 'send';
  const behavior = input.followUpBehavior ?? 'steer';
  if (input.altKey) return behavior === 'steer' ? 'queue' : 'steer';
  return behavior === 'steer' ? 'steer' : 'queue';
}

/** T55: what a rejected `steer_prompt` should make the composer do. */
export type SteerFailureKind = 'defer' | 'reject';

/**
 * Classify a `steer_prompt` rejection (T55).
 *
 * `defer` means the steer could not be admitted because the turn just ended,
 * is already stopping, has no step budget left or the pending-steer cap is
 * full. The prompt is not lost: the caller falls back to the follow-up queue
 * (or a direct send when the workspace is already idle). `reject` means the
 * prompt itself was refused (empty, too long, malformed) so the draft stays
 * exactly as typed and a short error is shown.
 */
export function classifySteerFailure(message: string): SteerFailureKind {
  const normalized = message.toLowerCase();
  if (
    normalized.includes('no turn is running') ||
    normalized.includes('already stopping') ||
    normalized.includes('no steps remain') ||
    normalized.includes('too many steers')
  ) {
    return 'defer';
  }
  return 'reject';
}
