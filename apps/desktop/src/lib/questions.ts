// T43 — pure helpers for the structured-question flow.
//
// The Rust host owns the pending-question lifecycle (see
// `apps/desktop/src-tauri/src/questions.rs`); this module keeps the frontend
// deterministic and testable: shape guards for Tauri payloads, the pending
// queue state reducer, local draft editing (single-select radio, multi-select
// checkboxes, optional "Other…" text) and validation/payload building that
// exactly mirrors the backend's `validate_answers` rules:
//
// * exactly one answer per question;
// * 0-based, unique, in-range option indices; at most one for single-select;
// * custom text only when the question allows it, trimmed, ≤ 500 chars, no
//   control characters (newlines/tabs allowed);
// * every question needs at least one selected option or non-empty custom text;
// * single-select accepts either an option *or* custom text, not both.
import type {
  PendingQuestion,
  QuestionAnswerInput,
  QuestionPrompt,
  QuestionResolvedEvent,
} from '../contract';
import type { QuestionSubmitKey } from './preferences';
import { validMcpForm } from './mcpForm';

/** Maximum characters of a free-form "Other…" answer (mirrors the backend). */
export const QUESTION_CUSTOM_MAX_CHARS = 500;

/** Editable draft for one question inside the dock. */
export interface QuestionDraft {
  /** 0-based selected option indices. */
  selected: number[];
  /** Whether the "Other…" choice is active (text may still be blank). */
  other: boolean;
  custom: string;
}

/** App-level state of the pending-question queue. Drafts stay in memory. */
export interface QuestionsState {
  /** Pending questions in arrival order; the dock shows the first. */
  pending: PendingQuestion[];
  /** Question id with a submit/skip command in flight (null when idle). */
  busyId: string | null;
  /** Last backend error for the active question (inline in the dock). */
  error: string | null;
}

export function initialQuestionsState(): QuestionsState {
  return { pending: [], busyId: null, error: null };
}

export function hasPendingQuestion(state: QuestionsState): boolean {
  return state.pending.length > 0;
}

/**
 * T69: true when a `question-asked` payload is a genuinely new arrival (not a
 * duplicate event and not one already recovered from `pending_questions` on
 * reload). Only new arrivals chime / raise an OS notification.
 */
export function isNewQuestionArrival(state: QuestionsState, id: string): boolean {
  return !state.pending.some((entry) => entry.id === id);
}

/** T69: which element owns an Enter keydown inside the question dock. */
export type QuestionEnterTarget = 'option' | 'textarea' | 'button' | 'other';

/** T69: what the dock should do with an Enter keydown. */
export type QuestionEnterAction =
  /** Submit/advance the whole form (validates every question first). */
  | 'submit'
  /** Toggle/select the focused option rather than submitting. */
  | 'select'
  /** Leave the browser default in place (newline in the textarea, button activation). */
  | 'native'
  /** Not an Enter we handle; let the event through untouched. */
  | 'none';

export interface QuestionEnterInput {
  key: string;
  metaKey?: boolean;
  ctrlKey?: boolean;
  shiftKey?: boolean;
  altKey?: boolean;
  submitKey: QuestionSubmitKey;
  target: QuestionEnterTarget;
}

/**
 * T69: mirror OpenCode's `questionEnter` (`question-keys.ts`) for a stacked
 * dock:
 *   - Mod+Enter (⌘Enter / Ctrl+Enter) always submits; Alt+Enter is never ours.
 *   - `enter` (default): plain Enter submits from anywhere except buttons
 *     (native activation: Submit submits, Skip skips); Shift+Enter selects a
 *     focused choice or adds a newline in the custom answer.
 *   - `modEnter`: plain Enter selects a focused choice or adds a newline in
 *     the custom answer; buttons keep native activation; only Mod+Enter
 *     submits.
 */
export function questionEnterAction(input: QuestionEnterInput): QuestionEnterAction {
  const {
    key,
    metaKey = false,
    ctrlKey = false,
    shiftKey = false,
    altKey = false,
    submitKey,
    target,
  } = input;
  if (key !== 'Enter' || altKey) return 'none';
  if (metaKey || ctrlKey) return 'submit';
  if (target === 'button') return 'native';
  if (target === 'textarea') {
    if (shiftKey) return 'native';
    return submitKey === 'enter' ? 'submit' : 'native';
  }
  if (target === 'option') {
    if (shiftKey || submitKey === 'modEnter') return 'select';
    return 'submit';
  }
  // Focus is on the form/section rather than a control: only the configured
  // submit key submits.
  if (shiftKey) return 'none';
  return submitKey === 'enter' ? 'submit' : 'none';
}

/** Bound navigation to the current tab strip or answer group. Ignore
 * shortcuts with modifiers, IME and typing targets in the dock handler. */
export function questionNavigation(key: string, index: number, count: number, tabs: boolean): number | undefined {
  if (count < 1 || index < 0 || index >= count) return undefined;
  if (key === 'Home') return 0;
  if (key === 'End') return count - 1;
  if (key === 'ArrowLeft' || (!tabs && key === 'ArrowUp')) return Math.max(0, index - 1);
  if (key === 'ArrowRight' || (!tabs && key === 'ArrowDown')) return Math.min(count - 1, index + 1);
  if (!tabs && /^[1-9]$/.test(key) && Number(key) <= count) return Number(key) - 1;
  return undefined;
}

/** True when `value` looks like a `PendingQuestion` Tauri payload. */
export function isPendingQuestionPayload(value: unknown): value is PendingQuestion {
  if (typeof value !== 'object' || value === null) return false;
  const candidate = value as Record<string, unknown>;
  if (typeof candidate.id !== 'string' || candidate.id.length === 0) return false;
  if (typeof candidate.call_id !== 'string') return false;
  if (typeof candidate.session_id !== 'string' || !candidate.session_id) return false;
  if (!Number.isSafeInteger(candidate.created_at)) return false;
  if (!Array.isArray(candidate.questions) || !candidate.questions.length || candidate.questions.length > 8) {
    return false;
  }
  const valid = candidate.questions.every((item) => {
    if (typeof item !== 'object' || item === null) return false;
    const question = item as Record<string, unknown>;
    return (
      typeof question.question === 'string' && !hasDisallowedControl(question.question) &&
      (question.header === undefined ||
        (typeof question.header === 'string' && !hasDisallowedControl(question.header, false))) &&
      (question.multiple === undefined || typeof question.multiple === 'boolean') &&
      (question.custom === undefined || typeof question.custom === 'boolean') &&
      Array.isArray(question.options) && question.options.length <= 8 &&
      question.options.every((option) => {
        if (typeof option !== 'object' || option === null) return false;
        const row = option as Record<string, unknown>;
        return typeof row.label === 'string' && !hasDisallowedControl(row.label, false) &&
          (row.description === undefined ||
            (typeof row.description === 'string' && !hasDisallowedControl(row.description, false)));
      })
    );
  });
  return valid && (!('mcp' in candidate) || (Object.hasOwn(candidate, 'mcp') &&
    validMcpForm(candidate.mcp, candidate.questions as QuestionPrompt[])));
}

/** Only the bounded question contract crosses from the event into a draft.
 * Capture nested choices so a caller cannot retarget selected indices later. */
function captureQuestion({ id, created_at, session_id, call_id, questions, mcp }: PendingQuestion): PendingQuestion {
  const prompts = questions.map(({ header, question, multiple = false, custom = true, options }) => {
    const choices = options.map(({ label, description }) => Object.freeze({ label, description }));
    Object.freeze(choices);
    return Object.freeze({ header, question, multiple, custom, options: choices });
  });
  Object.freeze(prompts);
  const origin = mcp && Object.freeze({ server: mcp.server, tool: mcp.tool, transport: mcp.transport });
  return Object.freeze({ id, created_at, session_id, call_id, questions: prompts, ...(origin && { mcp: origin }) });
}

/** Tauri may reorder JSON keys. Compare exactly what the user is answering. */
export function sameQuestionRequest(a: PendingQuestion, b: PendingQuestion): boolean {
  return a === b || (a.id === b.id && a.session_id === b.session_id && a.call_id === b.call_id &&
    a.created_at === b.created_at && a.questions.length === b.questions.length &&
    a.mcp?.server === b.mcp?.server && a.mcp?.tool === b.mcp?.tool && a.mcp?.transport === b.mcp?.transport &&
    a.questions.every((prompt, index) => {
      const next = b.questions[index];
      return prompt.question === next.question && prompt.header === next.header &&
        (prompt.multiple ?? false) === (next.multiple ?? false) &&
        (prompt.custom ?? true) === (next.custom ?? true) && prompt.options.length === next.options.length &&
        prompt.options.every(({ label, description }, i) =>
          label === next.options[i].label && description === next.options[i].description);
    }));
}

/**
 * A malformed status read is never evidence of absence. Preserve the object
 * identity of an existing question so older callbacks cannot be retargeted
 * when a queued question arrives. A UUID cannot change owner or contents.
 */
export function checkedQuestionQueue(
  payload: unknown,
  known: readonly PendingQuestion[],
): PendingQuestion[] | undefined {
  if (!Array.isArray(payload)) return undefined;
  const ids = new Set<string>();
  const pending: PendingQuestion[] = [];
  for (const entry of payload) {
    if (!isPendingQuestionPayload(entry) || ids.has(entry.id)) return undefined;
    ids.add(entry.id);
    const current = known.find((item) => item.id === entry.id);
    if (current && !sameQuestionRequest(current, entry)) return undefined;
    pending.push(current ?? captureQuestion(entry));
  }
  return pending;
}

/** True when `value` looks like a `QuestionResolvedEvent` Tauri payload. */
export function isQuestionResolvedPayload(value: unknown): value is QuestionResolvedEvent {
  if (typeof value !== 'object' || value === null) return false;
  const candidate = value as Record<string, unknown>;
  return (
    typeof candidate.id === 'string' &&
    candidate.id.length > 0 &&
    (candidate.status === 'answered' ||
      candidate.status === 'skipped' ||
      candidate.status === 'cancelled')
  );
}

/** Fresh empty drafts (one per question) for a newly arrived pending question. */
export function emptyDrafts(pending: PendingQuestion): QuestionDraft[] {
  return pending.questions.map(() => ({ selected: [], other: false, custom: '' }));
}

/**
 * Add a `question-asked` payload to the queue. Duplicate ids are ignored (the
 * event may race `pending_questions` on reload); a fresh question clears the
 * previous inline error.
 */
export function upsertPendingQuestion(
  state: QuestionsState,
  pending: PendingQuestion,
): QuestionsState {
  if (state.pending.some((entry) => entry.id === pending.id)) return state;
  return { ...state, pending: [...state.pending, captureQuestion(pending)], error: null };
}

/**
 * Apply a `question-resolved` payload / command result: remove the pending
 * entry and busy/error state for it. Unknown ids are a no-op (events can race
 * a command result).
 */
export function applyQuestionResolved(
  state: QuestionsState,
  resolved: Pick<QuestionResolvedEvent, 'id'>,
): QuestionsState {
  const pending = state.pending.filter((entry) => entry.id !== resolved.id);
  if (pending.length === state.pending.length) {
    return state.busyId === resolved.id ? { ...state, busyId: null } : state;
  }
  return {
    ...state,
    pending,
    busyId: state.busyId === resolved.id ? null : state.busyId,
    error: pending.length === 0 ? null : state.error,
  };
}

/**
 * Reconcile the queue with the authoritative `pending_questions` response
 * (mount/reload recovery and stale-answer refresh). Server order wins; unknown
 * local entries are dropped. Only a fully unchanged request keeps its draft.
 */
export function reconcileQuestions(
  state: QuestionsState,
  pending: readonly PendingQuestion[],
): QuestionsState {
  const same =
    pending.length === state.pending.length &&
    pending.every((entry, index) => {
      const current = state.pending[index];
      return current !== undefined && sameQuestionRequest(current, entry);
    });
  if (same) return state;
  const ids = new Set(pending.map((entry) => entry.id));
  return {
    ...state,
    pending: [...pending],
    busyId: state.busyId !== null && ids.has(state.busyId) ? state.busyId : null,
    error: pending.length === 0 ? null : state.error,
  };
}

function inRangeSelection(prompt: QuestionPrompt, selected: readonly number[]): number[] {
  const seen = new Set<number>();
  const out: number[] = [];
  for (const choice of selected) {
    if (!Number.isInteger(choice) || choice < 0 || choice >= prompt.options.length) continue;
    if (seen.has(choice)) continue;
    seen.add(choice);
    out.push(choice);
    if (!prompt.multiple) break;
  }
  return out;
}

/**
 * Select/deselect one option. Single-select replaces the current choice and
 * turns "Other…" off; multi-select toggles the index in ascending order.
 */
export function selectOption(
  draft: QuestionDraft,
  prompt: QuestionPrompt,
  optionIndex: number,
  checked?: boolean,
): QuestionDraft {
  if (!prompt.multiple) {
    return {
      ...draft,
      selected: checked === false ? [] : [optionIndex],
      other: false,
      custom: draft.custom,
    };
  }
  const next = new Set(inRangeSelection(prompt, draft.selected));
  const shouldSelect = checked ?? !next.has(optionIndex);
  if (shouldSelect) next.add(optionIndex);
  else next.delete(optionIndex);
  return { ...draft, selected: Array.from(next).sort((a, b) => a - b) };
}

/** A local draft edit only. "Other" has its own checkbox and typed answer.
 * MCP forms can have mutually exclusive choices even on a multi-select. */
export function toggleListedChoices(
  pending: PendingQuestion,
  index: number,
  draft: QuestionDraft,
): QuestionDraft | undefined {
  const prompt = pending.questions[index];
  if (!prompt?.multiple || 'mcp' in pending || prompt.options.length < 2 ||
      !isPendingQuestionPayload(pending) || !prompt.question.trim() ||
      inRangeSelection(prompt, draft.selected).length !== draft.selected.length) return;
  const labels = prompt.options.map(option => option.label.trim());
  if (labels.includes('') || new Set(labels).size !== labels.length) return;
  return {
    ...draft,
    selected: draft.selected.length === labels.length ? [] : labels.map((_, i) => i),
  };
}

/** Toggle the "Other…" choice. Turning it off clears its text. */
export function toggleOther(
  draft: QuestionDraft,
  prompt: QuestionPrompt,
  checked: boolean,
): QuestionDraft {
  if (!prompt.custom) return { ...draft, other: false, custom: '' };
  if (!checked) return { ...draft, other: false, custom: '' };
  if (!prompt.multiple) {
    return { ...draft, selected: [], other: true, custom: draft.custom };
  }
  return { ...draft, other: true, custom: draft.custom };
}

/**
 * Edit the "Other…" text. Typing selects "Other…" (and, for single-select,
 * clears the chosen option); a multi-select question keeps its checked options.
 */
export function setCustomText(
  draft: QuestionDraft,
  prompt: QuestionPrompt,
  text: string,
): QuestionDraft {
  if (!prompt.custom) return { ...draft, other: false, custom: '' };
  if (prompt.multiple) {
    return { ...draft, custom: text, other: draft.other || text.length > 0 };
  }
  return {
    ...draft,
    selected: text.length > 0 ? [] : draft.selected,
    other: true,
    custom: text,
  };
}

// Match opencode_tui::questions::has_forbidden_control before trimming.
// Keep ZWNJ and ZWJ for Persian, Indic and joined emoji.
export function hasDisallowedControl(text: string, multiline = true): boolean {
  for (const character of text) {
    const code = character.codePointAt(0) ?? 0;
    if (multiline && (code === 0x09 || code === 0x0a)) continue;
    if (code < 0x20 || (code >= 0x7f && code <= 0x9f) ||
        code === 0xad || code === 0x34f || code === 0x61c || code === 0x180e ||
        code === 0x200b || code === 0x200e || code === 0x200f ||
        (code >= 0x2028 && code <= 0x202e) || (code >= 0x2060 && code <= 0x206f) ||
        (code >= 0xd800 && code <= 0xdfff) || code === 0xfeff ||
        (code >= 0xfff9 && code <= 0xfffb) || code === 0xe0001 ||
        (code >= 0xe0020 && code <= 0xe007f)) return true;
  }
  return false;
}

/**
 * Validate one question's draft. Returns a user-facing inline error or null.
 * Mirrors the backend's rules so the dock validates before calling IPC.
 */
export function validateQuestionDraft(prompt: QuestionPrompt, draft: QuestionDraft): string | null {
  const selected = inRangeSelection(prompt, draft.selected);
  const hasOption = selected.length > 0;
  const otherActive = prompt.custom && draft.other;
  if (otherActive && hasDisallowedControl(draft.custom)) {
    return 'Your answer contains characters that are not allowed.';
  }
  const customText = otherActive ? draft.custom.trim() : '';
  // Rust uses chars().count(), so astral characters count once.
  if (customText.length > QUESTION_CUSTOM_MAX_CHARS &&
      (customText.length > 2 * QUESTION_CUSTOM_MAX_CHARS ||
       Array.from(customText).length > QUESTION_CUSTOM_MAX_CHARS)) {
    return `Your answer must be at most ${QUESTION_CUSTOM_MAX_CHARS} characters.`;
  }
  if (prompt.multiple) {
    if (!hasOption && customText.length === 0) {
      return otherActive
        ? 'Type your own answer to continue.'
        : 'Select at least one option or type your own answer.';
    }
    return null;
  }
  if (hasOption && !otherActive) return null;
  if (otherActive && customText.length > 0) return null;
  if (otherActive) return 'Type your own answer, or choose an option.';
  return 'Select an option or type your own answer.';
}

/** Result of validating every draft and building the IPC answer payload. */
export type QuestionAnswersResult =
  | { ok: true; answers: QuestionAnswerInput[] }
  | { ok: false; index: number; error: string };

/**
 * Validate all questions and build the exact `answer_question` payload. The
 * first invalid question (by index) is reported with its inline error.
 */
export function buildQuestionAnswers(
  pending: PendingQuestion,
  drafts: readonly QuestionDraft[],
): QuestionAnswersResult {
  const answers: QuestionAnswerInput[] = [];
  for (let index = 0; index < pending.questions.length; index += 1) {
    const prompt = pending.questions[index] as QuestionPrompt;
    const draft = drafts[index] ?? { selected: [], other: false, custom: '' };
    const error = validateQuestionDraft(prompt, draft);
    if (error !== null) return { ok: false, index, error };
    const selected = inRangeSelection(prompt, draft.selected);
    const otherActive = prompt.custom && draft.other;
    const custom = otherActive ? draft.custom.trim() : '';
    const singleOther = !prompt.multiple && otherActive;
    answers.push({
      selected: singleOther ? [] : [...selected].sort((a, b) => a - b),
      custom: custom.length > 0 ? custom : null,
    });
  }
  return { ok: true, answers };
}

/** True when every question has a valid draft (used to disable Submit). */
export function draftsComplete(pending: PendingQuestion, drafts: readonly QuestionDraft[]): boolean {
  return buildQuestionAnswers(pending, drafts).ok;
}

/** `1 of 3 questions` progress copy for a multi-question form. */
export function questionProgress(index: number, total: number): string {
  return `${index + 1} of ${total} questions`;
}

/** Dock heading: `Question` for one, `Questions` for several. */
export function questionTitle(pending: PendingQuestion): 'Question' | 'Questions' {
  return pending.questions.length === 1 ? 'Question' : 'Questions';
}
