// T71: lazy new-thread draft rules.
//
// Opening a new chat no longer creates an empty SQLite session row. The
// workbench enters an ephemeral "new thread" state (`activeSessionId === null`)
// and the host only creates the session on the first `send_prompt`.
//
// While that draft is in progress the sidebar/Inbox show a single
// **New thread** draft row only when the user has actually started something:
//
//   * typed non-empty draft text,
//   * staged image attachments or quote cards (in-memory, T34/T46),
//   * or made a non-default choice ("changed stuff around"): a custom primary
//     agent, another chat model than the one the thread started with, or a
//     per-chat access mode different from the default.
//
// An untouched New session leaves no row. A started draft survives switching
// away/reload: the raw text already lives in the T18 `new` draft bucket and a
// small persisted intent record (`truongcode.ui.newThreadDraft.v1`, below)
// remembers the agent/model/access selection so the draft row can restore it
// when clicked. Sending from the new thread moves the draft/queue/access onto
// the created session (T23/T60) and clears this record; the real session row
// then replaces the draft row.
//
// Pure module: no React/DOM/Tauri.

import { historyKey } from './historyNamespace';
import { isAccessMode, type AccessMode } from './accessMode';

/** Default primary agent for every new chat (T65). */
export const NEW_THREAD_DEFAULT_AGENT = 'build';
/** localStorage key for the persisted new-thread draft intent record. */
export const NEW_THREAD_DRAFT_STORAGE_KEY = historyKey('truongcode.ui.newThreadDraft.v1');
/** Longest draft preview snippet shown on the rail draft row. */
export const NEW_THREAD_DRAFT_SNIPPET_LENGTH = 72;
/** Fallback title when only staged images / quotes / a choice started the draft. */
export const NEW_THREAD_DRAFT_FALLBACK_TITLE = 'New thread draft';

const SCHEMA_VERSION = 1;

/**
 * Selection remembered for an in-progress new-thread draft so it can be
 * restored from the sidebar/Inbox draft row or after a reload.
 */
export interface NewThreadDraftMeta {
  /** Selected primary agent (`build` = default). */
  agent: string;
  /** Chat model the draft was using. */
  modelId: string;
  /**
   * Model the empty new thread started from. Persisted so a model-only draft
   * still counts as started after a reload (the runtime default may already
   * have become `modelId`, so the live baseline alone cannot tell).
   */
  baselineModelId: string;
  /** Explicit per-chat access mode chosen for this draft. */
  accessMode: AccessMode;
}

export interface NewThreadDraftStorage {
  getItem: (key: string) => string | null;
  setItem: (key: string, value: string) => void;
  removeItem: (key: string) => void;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function defaultStorage(): NewThreadDraftStorage | null {
  try {
    if (
      typeof window === 'undefined' ||
      window.localStorage === undefined ||
      typeof window.localStorage.removeItem !== 'function'
    ) {
      return null;
    }
    return window.localStorage;
  } catch {
    return null;
  }
}

/** Validate arbitrary parsed JSON into a new-thread intent record, or null. */
export function parseNewThreadDraftMeta(raw: unknown): NewThreadDraftMeta | null {
  if (!isRecord(raw) || raw.version !== SCHEMA_VERSION) return null;
  if (!isAccessMode(raw.accessMode)) return null;
  const rawAgent = typeof raw.agent === 'string' ? raw.agent.trim() : '';
  const rawModel = typeof raw.modelId === 'string' ? raw.modelId.trim() : '';
  const rawBaseline = typeof raw.baselineModelId === 'string' ? raw.baselineModelId.trim() : '';
  return {
    agent: rawAgent.length > 0 ? rawAgent : NEW_THREAD_DEFAULT_AGENT,
    modelId: rawModel,
    baselineModelId: rawBaseline,
    accessMode: raw.accessMode,
  };
}

/** Load the persisted new-thread intent record (null on missing/corrupt/errors). */
export function loadNewThreadDraftMeta(
  storage: NewThreadDraftStorage | null = defaultStorage(),
): NewThreadDraftMeta | null {
  if (storage === null) return null;
  try {
    const raw = storage.getItem(NEW_THREAD_DRAFT_STORAGE_KEY);
    if (raw === null || raw.trim().length === 0) return null;
    return parseNewThreadDraftMeta(JSON.parse(raw) as unknown);
  } catch {
    return null;
  }
}

/** Persist the new-thread intent record; false when storage is unavailable/throws. */
export function saveNewThreadDraftMeta(
  meta: NewThreadDraftMeta,
  storage: NewThreadDraftStorage | null = defaultStorage(),
): boolean {
  if (storage === null) return false;
  try {
    storage.setItem(
      NEW_THREAD_DRAFT_STORAGE_KEY,
      JSON.stringify({ version: SCHEMA_VERSION, ...meta }),
    );
    return true;
  } catch {
    return false;
  }
}

/** Remove the persisted new-thread intent record (sent / discarded / empty). */
export function clearNewThreadDraftMeta(
  storage: NewThreadDraftStorage | null = defaultStorage(),
): boolean {
  if (storage === null) return false;
  try {
    storage.removeItem(NEW_THREAD_DRAFT_STORAGE_KEY);
    return true;
  } catch {
    return false;
  }
}

/** True when two intent records describe the same selection. */
export function sameNewThreadDraftSelection(
  left: NewThreadDraftMeta | null,
  right: NewThreadDraftMeta | null,
): boolean {
  if (left === null || right === null) return left === right;
  return (
    left.agent === right.agent &&
    left.modelId === right.modelId &&
    left.baselineModelId === right.baselineModelId &&
    left.accessMode === right.accessMode
  );
}

/**
 * The model a new-thread draft's "changed model" rule compares against: the
 * persisted intent record's entry model when one exists, else the live entry
 * baseline, else the current model. Keeps a model-only draft started across
 * reloads (runtime default = chosen model, meta baseline = the old model).
 */
export function newThreadBaselineModel(
  meta: Pick<NewThreadDraftMeta, 'baselineModelId'> | null,
  liveBaselineModelId: string | null,
  currentModelId: string,
): string {
  if (meta !== null && meta.baselineModelId.length > 0) return meta.baselineModelId;
  if (liveBaselineModelId !== null && liveBaselineModelId.length > 0) return liveBaselineModelId;
  return currentModelId;
}

/** Inputs for the started/choice rules of the currently displayed new thread. */
export interface NewThreadDraftInput {
  text: string;
  imageCount: number;
  quoteCount: number;
  agent: string;
  defaultAgent?: string;
  modelId: string;
  accessMode: AccessMode;
  /** Model the empty new thread started with (`null` when unknown). */
  baselineModelId: string | null;
  /** Default access mode for a chat with no explicit per-chat choice. */
  defaultAccessMode: AccessMode;
}

export interface NewThreadChoiceChanges {
  agent: boolean;
  model: boolean;
  access: boolean;
}

/** Which non-default choices the new-thread draft currently carries. */
export function newThreadChoiceChanges(input: NewThreadDraftInput): NewThreadChoiceChanges {
  const agent =
    typeof input.agent === 'string' &&
    input.agent.trim().length > 0 &&
    input.agent !== (input.defaultAgent ?? NEW_THREAD_DEFAULT_AGENT);
  const model =
    input.baselineModelId !== null &&
    input.baselineModelId.length > 0 &&
    input.modelId.length > 0 &&
    input.modelId !== input.baselineModelId;
  const access = input.accessMode !== input.defaultAccessMode;
  return { agent, model, access };
}

/** True when the draft carries typed text, staged images or quote cards. */
export function hasNewThreadContent(input: {
  text: string;
  imageCount: number;
  quoteCount: number;
}): boolean {
  return (
    (typeof input.text === 'string' && input.text.trim().length > 0) ||
    input.imageCount > 0 ||
    input.quoteCount > 0
  );
}

/**
 * Whether the new-thread draft has been started and should own a sidebar /
 * Inbox "New thread" draft row. Content OR any non-default choice counts.
 */
export function isNewThreadStarted(input: NewThreadDraftInput): boolean {
  if (hasNewThreadContent(input)) return true;
  const changes = newThreadChoiceChanges(input);
  return changes.agent || changes.model || changes.access;
}

/** Short selection flags for the draft row tooltip / accessibility text. */
export function newThreadChoiceFlags(
  input: NewThreadDraftInput,
  labels: { agent?: string; model?: string; access?: string } = {},
): string[] {
  const changes = newThreadChoiceChanges(input);
  const flags: string[] = [];
  if (changes.agent) flags.push(labels.agent ?? input.agent);
  if (changes.model) flags.push(labels.model ?? input.modelId);
  if (changes.access) flags.push(labels.access ?? input.accessMode);
  return flags;
}

/** First non-empty line, whitespace collapsed, capped with an ellipsis. */
export function newThreadDraftSnippet(text: string, maxLength = NEW_THREAD_DRAFT_SNIPPET_LENGTH): string {
  if (typeof text !== 'string') return '';
  const limit = Math.max(
    1,
    Math.trunc(Number.isFinite(maxLength) ? maxLength : NEW_THREAD_DRAFT_SNIPPET_LENGTH),
  );
  for (const candidate of text.replace(/\r\n?/g, '\n').split('\n')) {
    const cleaned = candidate.replace(/\s+/g, ' ').trim();
    if (cleaned.length === 0) continue;
    if (cleaned.length <= limit) return cleaned;
    return `${cleaned.slice(0, limit - 1).trimEnd()}…`;
  }
  return '';
}

/**
 * Row title + one-line meta for a new-thread draft row. Text drafts show their
 * snippet; choice/image-only drafts show "New thread draft", with the changed
 * choices (or staged counts) as quiet flags.
 */
export function newThreadDraftPresentation(input: {
  text: string;
  imageCount: number;
  quoteCount: number;
  flags?: readonly string[];
}): { title: string; detail: string } {
  const snippet = newThreadDraftSnippet(input.text);
  const title = snippet.length > 0 ? snippet : NEW_THREAD_DRAFT_FALLBACK_TITLE;
  const bits: string[] = [];
  if (snippet.length === 0) {
    if (input.imageCount > 0) bits.push(`${input.imageCount} image${input.imageCount === 1 ? '' : 's'}`);
    if (input.quoteCount > 0) bits.push(`${input.quoteCount} quote${input.quoteCount === 1 ? '' : 's'}`);
  }
  for (const flag of input.flags ?? []) {
    if (flag.length > 0 && !bits.includes(flag)) bits.push(flag);
  }
  return { title, detail: bits.join(' · ') };
}
