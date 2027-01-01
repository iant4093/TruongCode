import { historyKey } from './historyNamespace';
import { isPrivateCommand } from './secretCommands';
import { homeFolderPath } from './workspaceHome';
import { projectNameError, validProjectNamePath } from './projectNames';
import type { ReasoningVariantId } from '../contract';
import { isAccessMode, loadAccessModes, saveAccessModes, type AccessMode } from './accessMode';
import { loadDrafts, MAX_DRAFT_LENGTH, MAX_DRAFT_ENTRIES, retireLegacyDraft } from './drafts';
import {
  compareQueueRecall, loadQueueStore, markPromptRecall, MAX_QUEUE_ITEMS, parseQueueStore,
  plainSteerText, retireQueueRecall, saveQueueStore, type QueuedPrompt,
} from './followups';
import { deliveryAttemptId } from './queueDelivery';
import { clearNewThreadDraftMeta } from './newThreadDraft';

export const WORKSPACE_DRAFTS_KEY = historyKey('truongcode.ui.workspaceDrafts.v1');

export interface DraftChoice {
  modelId: string;
  baselineModelId: string;
  agent: string;
  effectiveModelId?: string;
  effort?: ReasoningVariantId;
}

export interface DraftContent {
  text?: string;
  queue?: QueuedPrompt[];
}

export interface WorkspaceDraft extends DraftContent {
  workspace: string;
  access?: AccessMode;
  choice?: DraftChoice;
  held?: true;
}

export interface DraftBook {
  entries: WorkspaceDraft[];
  unassigned?: DraftContent;
}

type Store = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;
const efforts = new Set(['default', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'persistent']);
const MAX_BOOK_LENGTH = 2_000_000;

function local(): Store | null {
  try {
    return typeof window === 'undefined' ? null : window.localStorage;
  } catch {
    return null;
  }
}

function record(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function identifier(value: unknown, max = 512): value is string {
  return typeof value === 'string' && value.length > 0 && value.length <= max &&
    value.trim() === value && !/[\u0000-\u001f\u007f]/.test(value);
}

function choice(raw: unknown): DraftChoice | undefined {
  if (!record(raw) || !identifier(raw.modelId) || !identifier(raw.baselineModelId) ||
      !identifier(raw.agent, 64)) return;
  const result: DraftChoice = {
    modelId: raw.modelId, baselineModelId: raw.baselineModelId, agent: raw.agent,
  };
  if (raw.effectiveModelId !== undefined) {
    if (!identifier(raw.effectiveModelId)) return;
    result.effectiveModelId = raw.effectiveModelId;
  }
  if (raw.effort !== undefined) {
    if (!result.effectiveModelId || typeof raw.effort !== 'string' || !efforts.has(raw.effort)) return;
    result.effort = raw.effort as ReasoningVariantId;
  }
  return result;
}

/** Reuse the queue's FIFO, duplicate-id, length and command validation.
 * Orphaned data can be recovered as text only, never as a command override. */
function content(raw: unknown, legacy = false): DraftContent | undefined {
  if (!record(raw)) return;
  const text = typeof raw.text === 'string' && raw.text.length <= MAX_DRAFT_LENGTH &&
    !isPrivateCommand(raw.text) ? raw.text : '';
  const items = parseQueueStore({ version: 1, queues: { new: raw.queue } }).new
    ?.filter((item) => identifier(item.id));
  const queue = legacy ? items?.map(({ id, text, createdAt }) => ({ id, text, createdAt })) : items;
  if (text || queue?.length) return { ...(text ? { text } : {}), ...(queue?.length ? { queue } : {}) };
}

function entry(raw: unknown): WorkspaceDraft | undefined {
  if (!record(raw) || typeof raw.workspace !== 'string' || raw.workspace.length > 4096 ||
      /[\u0000-\u001f\u007f]/.test(raw.workspace) || !/^(?:[A-Za-z]:)?\//.test(raw.workspace)) return;
  const value = content(raw);
  const selected = choice(raw.choice);
  const access = isAccessMode(raw.access) ? raw.access : undefined;
  if (!value && !selected && !access) return;
  return {
    workspace: raw.workspace, ...value, ...(access && { access }), ...(selected && { choice: selected }),
    ...(value?.queue && raw.held === true && { held: true }),
  };
}

/** The normalized host key is compared verbatim. Never fold case, remove a
 * trailing slash or reinterpret an unsanitized string as a different root. */
export function draftAt(book: DraftBook, workspace: string): WorkspaceDraft | undefined {
  return book.entries.find((row) => row.workspace === workspace);
}

export interface DraftFolder {
  workspace: string;
  label: string;
}

/** Labels for the path editor only. A draft does not add a project to the
 * host listing or authorize opening it. Keep the original path verbatim. */
export function parkedDraftFolders(
  book: DraftBook, current: string, listed: readonly { path: string }[], windows: boolean,
): DraftFolder[] {
  if (!validProjectNamePath(current) || current.startsWith('//')) return [];
  const pathKey = (path: string) => windows ? path.toLowerCase() : path;
  const known = new Set([pathKey(current), ...listed.map(row => pathKey(row.path))]);
  const labelKey = (name: string) => name.normalize('NFKC').toLowerCase().replace(/\s+/gu, ' ');
  const rows: DraftFolder[] = [];
  for (const { workspace, text, queue } of book.entries.slice(-MAX_DRAFT_ENTRIES).reverse()) {
    if (known.has(pathKey(workspace)) || (!text?.trim() && !queue?.length) ||
        !validProjectNamePath(workspace) || homeFolderPath(workspace, windows) !== workspace) continue;
    const label = workspace.slice(workspace.lastIndexOf('/') + 1);
    if (!projectNameError(label)) rows.push({ workspace, label });
  }
  // Reveal at most one parent for duplicate folder names. If that still
  // leaves an ambiguous label, the user can enter the full path manually.
  const labels = rows.map(row => labelKey(row.label));
  for (const [index, row] of rows.entries()) {
    const duplicate = labels.indexOf(labels[index]) !== labels.lastIndexOf(labels[index]);
    if (!duplicate) continue;
    const parent = row.workspace.split('/').at(-2);
    if (parent && !/^[A-Za-z]:$/.test(parent)) row.label = parent + ' / ' + row.label;
  }
  const resolved = rows.map(row => labelKey(row.label));
  return rows.filter(({ label }, index) => !projectNameError(label) &&
    resolved.indexOf(resolved[index]) === resolved.lastIndexOf(resolved[index]));
}

export function patchDraft(
  book: DraftBook,
  workspace: string,
  patch: Partial<Omit<WorkspaceDraft, 'workspace'>>,
): DraftBook {
  const current = draftAt(book, workspace);
  const next = entry({ ...current, ...patch, workspace });
  if (!current && !next) return book;
  const entries = book.entries.filter((row) => row.workspace !== workspace);
  if (next) entries.push(next);
  return { ...book, entries: entries.slice(-MAX_DRAFT_ENTRIES) };
}

// Each draft patch revalidates its queue for persistence. Associate that
// exact in-memory result with the live objects used by the inline editor.
// A deserialized book has no such association, even if its data is equal.
type QueueLink = {
  workspace: string;
  queue: QueuedPrompt[];
  saved: QueuedPrompt[];
  unchanged: (() => boolean)[];
};

function routing(row: QueuedPrompt) {
  return JSON.stringify([row.target, row.overrides, row.delivery, row.recall]);
}

/** Snapshot by reference for the long strings. Only short metadata is encoded. */
function linkRow(workspace: string, source: QueuedPrompt[], saved: QueuedPrompt[], i: number) {
  const live = source[i];
  const copy = saved[i];
  if (live.target && (live.target.kind !== 'draft' || live.target.workspace !== workspace)) return;
  const { id, text, createdAt } = live;
  const route = routing(live);
  const extra = JSON.stringify([live.inPlace, live.quotePreview]);
  const same = (row: QueuedPrompt) => row.id === id && row.text === text &&
    row.createdAt === createdAt && routing(row) === route;
  if (!same(copy)) return;
  return () => live === source[i] && copy === saved[i] && same(live) && same(copy) &&
    JSON.stringify([live.inPlace, live.quotePreview]) === extra;
}

export class WorkspaceDraftQueues {
  private readonly links = new WeakMap<WorkspaceDraft, QueueLink>();

  project(draft: WorkspaceDraft | undefined): QueuedPrompt[] | undefined {
    if (!draft) return;
    const link = this.links.get(draft);
    if (!link) return draft.queue;
    if (link.workspace === draft.workspace && link.saved === draft.queue &&
        link.unchanged.length === draft.queue.length && link.queue.length === draft.queue.length &&
        link.unchanged.every(valid => valid())) return link.queue;
    this.links.delete(draft);
    return draft.queue;
  }

  patch(
    book: DraftBook, workspace: string, patch: Partial<Omit<WorkspaceDraft, 'workspace'>>,
    commit?: (next: DraftBook) => boolean,
  ) {
    const previous = draftAt(book, workspace);
    const queue = 'queue' in patch ? patch.queue : this.project(previous);
    const next = patchDraft(book, workspace, patch);
    if (commit && !commit(next)) return book;
    if (previous) this.links.delete(previous);
    const draft = draftAt(next, workspace);
    if (queue && draft?.queue && queue.length === draft.queue.length) {
      const unchanged: QueueLink['unchanged'] = [];
      for (let i = 0; i < queue.length; i++) {
        const valid = linkRow(workspace, queue, draft.queue, i);
        if (!valid) return next;
        unchanged.push(valid);
      }
      this.links.set(draft, { workspace, queue, saved: draft.queue, unchanged });
    }
    return next;
  }
}

export function withoutPending<T>(source: Record<string, T>): Record<string, T> {
  if (!Object.hasOwn(source, 'new')) return source;
  const result = { ...source };
  delete result.new;
  return result;
}

export function projectPending<T>(source: Record<string, T>, value: T | undefined): Record<string, T> {
  return value === undefined ? withoutPending(source) : { ...source, new: value };
}

export function loadWorkspaceDrafts(storage = local()): DraftBook {
  const entries: WorkspaceDraft[] = [];
  if (!storage) return { entries };
  try {
    const text = storage.getItem(WORKSPACE_DRAFTS_KEY);
    if (text === null) {
      const unassigned = content({ text: loadDrafts(storage).new, queue: loadQueueStore(storage).new }, true);
      return { entries, ...(unassigned && { unassigned }) };
    }
    if (text.length > MAX_BOOK_LENGTH) return { entries };
    const parsed: unknown = JSON.parse(text);
    if (!record(parsed) || parsed.version !== 1 || !Array.isArray(parsed.entries)) return { entries };
    for (const value of parsed.entries.slice(-MAX_DRAFT_ENTRIES)) {
      const row = entry(value);
      if (row && !entries.some((existing) => existing.workspace === row.workspace)) entries.push(row);
    }
    const unassigned = content(parsed.unassigned, true);
    return { entries, ...(unassigned && { unassigned }) };
  } catch {
    return { entries };
  }
}

function workspaceDraftWire(book: DraftBook, compare = false): string {
  const entries = book.entries.slice(-MAX_DRAFT_ENTRIES).map(entry).filter(Boolean);
  if (compare) entries.forEach(row => compareQueueRecall(row?.queue));
  const unassigned = content(book.unassigned, true);
  return JSON.stringify({ version: 1, entries, unassigned });
}

/** A new chat doesn't have a server ID yet. While awaiting that ID keep a
 * review-only row in the saved project, independent of its editable tail.
 * After a restart this is an ordinary unconfirmed row without a target. */
export interface DraftDelivery {
  workspace: string;
  index: number;
  pending: QueuedPrompt;
  /** The exact live queue item is returned only after a definite refusal. */
  original?: QueuedPrompt;
}

export function draftDelivery(
  book: DraftBook, workspace: string, source: string | QueuedPrompt, authored = false,
): DraftDelivery | undefined {
  const draft = draftAt(book, workspace);
  if (!draft) return;
  const attempt = deliveryAttemptId();
  if (!attempt) return;
  const delivery = { attempt, destination: { kind: 'draft' as const, workspace } };
  const queue = draft.queue ?? [];
  if (typeof source === 'string') {
    if (draft.text !== source || !plainSteerText(source.trim()) || isPrivateCommand(source) ||
        source.length > MAX_DRAFT_LENGTH || queue.length >= MAX_QUEUE_ITEMS) return;
    const pending = { id: attempt, text: source, createdAt: Date.now(), delivery };
    if (authored) markPromptRecall(pending);
    return { workspace, index: 0, pending };
  }
  const index = queue.findIndex(row => row.id === source.id);
  const item = queue[index];
  if (!item || item.text !== source.text || item.createdAt !== source.createdAt ||
      routing(item) !== routing(source) || source.sending) return;
  const { id, text, createdAt, overrides } = item;
  const pending = { id, text, createdAt, ...(overrides && { overrides }), delivery };
  markPromptRecall(pending, source);
  return { workspace, index, original: source, pending };
}

export function withDraftDelivery(queue: QueuedPrompt[] = [], { pending, index }: DraftDelivery) {
  if (queue.length >= MAX_QUEUE_ITEMS || queue.some(item => item.id === pending.id)) return;
  const rows = queue.slice();
  rows.splice(index, 0, pending);
  return rows;
}

function pendingBook(book: DraftBook, delivery?: DraftDelivery) {
  if (!delivery) return book;
  const draft = draftAt(book, delivery.workspace);
  const queue = withDraftDelivery(draft?.queue, delivery);
  if (!queue || (!draft && book.entries.length >= MAX_DRAFT_ENTRIES)) return;
  return patchDraft(book, delivery.workspace, { queue, held: true });
}

/** Even a no-op queue save must match the same pending first message.
 * Never rewrite the book to perform this check. */
export function matchesSavedWorkspaceDrafts(
  current: DraftBook, before?: DraftDelivery, storage = local(),
): boolean {
  if (!storage) return false;
  const previous = pendingBook(current, before);
  try { return !!previous && storage.getItem(WORKSPACE_DRAFTS_KEY) === workspaceDraftWire(previous, true); }
  catch { return false; }
}

/** Compare the entire book, including the exact in-flight attempt, before
 * any write. A different launch may have reviewed it and started a retry. */
export function replaceWorkspaceDrafts(
  current: DraftBook, next: DraftBook, workspace: string, before?: DraftDelivery, after?: DraftDelivery,
  storage = local(),
): boolean {
  if (!storage) return false;
  const previous = pendingBook(current, before);
  const candidate = pendingBook(next, after);
  if (!previous || !candidate || previous.entries.some(row =>
    row.workspace !== workspace && row.queue?.some(item => item.delivery) && !draftAt(candidate, row.workspace))) {
    return false;
  }
  try {
    if (storage.getItem(WORKSPACE_DRAFTS_KEY) !== workspaceDraftWire(previous, true)) return false;
    const value = workspaceDraftWire(candidate);
    if (value.length > MAX_BOOK_LENGTH) return false;
    storage.setItem(WORKSPACE_DRAFTS_KEY, value);
    candidate.entries.forEach(row => retireQueueRecall(row.queue));
    return storage.getItem(WORKSPACE_DRAFTS_KEY) === value;
  } catch {
    return false;
  }
}

/** A recovered queue must not replace a newer draft or evict another project. */
export function replaceSavedDraftQueue(
  current: DraftBook, next: DraftBook, workspace: string, storage = local(),
): boolean {
  if (!storage || current.entries.some(row => row.workspace !== workspace && !next.entries.includes(row))) return false;
  try {
    return storage.getItem(WORKSPACE_DRAFTS_KEY) === workspaceDraftWire(current, true) &&
      saveWorkspaceDrafts(next, storage) && storage.getItem(WORKSPACE_DRAFTS_KEY) === workspaceDraftWire(next);
  } catch {
    return false;
  }
}

export function saveWorkspaceDrafts(book: DraftBook, storage = local()): boolean {
  if (!storage) return false;
  try {
    const value = workspaceDraftWire(book);
    if (value.length > MAX_BOOK_LENGTH) return false;
    storage.setItem(WORKSPACE_DRAFTS_KEY, value);
    book.entries.forEach(row => retireQueueRecall(row.queue));
    return true;
  } catch {
    return false;
  }
}

/** Commit the quarantine before removing any legacy data. Never copy a
 * project-less access grant, provider choice, agent or command override. */
export function migrateWorkspaceDrafts(
  book: DraftBook, storage = local(), retire?: (text: string) => void,
): void {
  if (!storage) return;
  try {
    if (storage.getItem(WORKSPACE_DRAFTS_KEY) !== null || !saveWorkspaceDrafts(book, storage)) return;
    const queues = loadQueueStore(storage);
    const access = loadAccessModes(storage);
    if (book.unassigned?.text) {
      if (retire) retire(book.unassigned.text);
      else retireLegacyDraft(book.unassigned.text, storage);
    }
    if (queues.new) saveQueueStore(withoutPending(queues), storage);
    if (access.new) saveAccessModes(withoutPending(access), storage);
    clearNewThreadDraftMeta(storage);
  } catch {
    // A storage failure leaves the quarantine in memory for this launch.
  }
}
