import { isPrivateCommand } from './secretCommands';
import type { ReasoningVariantId } from '../contract';
import { isAccessMode, loadAccessModes, saveAccessModes, type AccessMode } from './accessMode';
import { loadDrafts, MAX_DRAFT_LENGTH, MAX_DRAFT_ENTRIES, saveDrafts } from './drafts';
import { loadQueueStore, parseQueueStore, saveQueueStore, type QueuedPrompt } from './followups';
import { clearNewThreadDraftMeta } from './newThreadDraft';

export const WORKSPACE_DRAFTS_KEY = 'truongcode.ui.workspaceDrafts.v1';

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

export function saveWorkspaceDrafts(book: DraftBook, storage = local()): boolean {
  if (!storage) return false;
  try {
    const entries = book.entries.slice(-MAX_DRAFT_ENTRIES).map(entry).filter(Boolean);
    const unassigned = content(book.unassigned, true);
    const value = JSON.stringify({ version: 1, entries, unassigned });
    if (value.length > MAX_BOOK_LENGTH) return false;
    storage.setItem(WORKSPACE_DRAFTS_KEY, value);
    return true;
  } catch {
    return false;
  }
}

/** Commit the quarantine before removing any legacy data. Never copy a
 * project-less access grant, provider choice, agent or command override. */
export function migrateWorkspaceDrafts(book: DraftBook, storage = local()): void {
  if (!storage) return;
  try {
    if (storage.getItem(WORKSPACE_DRAFTS_KEY) !== null || !saveWorkspaceDrafts(book, storage)) return;
    const drafts = loadDrafts(storage);
    const queues = loadQueueStore(storage);
    const access = loadAccessModes(storage);
    if (drafts.new) saveDrafts(withoutPending(drafts), storage);
    if (queues.new) saveQueueStore(withoutPending(queues), storage);
    if (access.new) saveAccessModes(withoutPending(access), storage);
    clearNewThreadDraftMeta(storage);
  } catch {
    // A storage failure leaves the quarantine in memory for this launch.
  }
}
