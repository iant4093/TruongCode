import type { AsidePreview, AsideTarget } from '../contract';
import { formatTokenRate } from './format';
import type { WorkbenchState } from './workbench';

export interface SideExchange {
  question: string;
  answer: string;
}

export interface SideQuestion {
  target: AsideTarget;
  generation: number;
  tab: string | null;
  anchor: HTMLElement | null;
  question: string;
}

const encoder = new TextEncoder();
const unsafe = /[\u0000-\u0008\u000b-\u001f\u007f-\u009f\u061c\u200b-\u200f\u2028-\u202e\u2060-\u206f\ufeff]/u;

export function asideTarget(board: WorkbenchState): AsideTarget | null {
  const row = board.activeSession;
  const matches = board.models.filter((model) => model.id === board.modelId);
  const provider = matches.length === 1 ? matches[0]?.provider : undefined;
  if (!row || row.id !== board.activeSessionId || row.parent_id !== null ||
      !provider || !board.workspacePath || !row.model_id || row.mode !== board.mode) return null;
  return {
    chat: { session_id: row.id, workspace: board.workspacePath, agent: board.agent, model: board.modelId },
    created_at: row.created_at, base_model: row.model_id, provider, mode: board.mode,
  };
}

export function sameAsideTarget(a: AsideTarget, b: AsideTarget | null) {
  return b !== null && a.chat.session_id === b.chat.session_id && a.created_at === b.created_at &&
    a.chat.workspace === b.chat.workspace && a.chat.agent === b.chat.agent &&
    a.chat.model === b.chat.model && a.mode === b.mode &&
    a.base_model === b.base_model && a.provider === b.provider;
}

export function questionError(question: string): string | null {
  if (question.length > 2048 || encoder.encode(question).length > 2048) return 'Keep the question under 2 KiB.';
  if (unsafe.test(question)) return 'Remove hidden control characters from the question.';
  return null;
}

export function safeAsideAnswer(value: unknown): value is string {
  return typeof value === 'string' && value.length <= 32768 && !!value.trim() &&
    encoder.encode(value).length <= 32768 && !unsafe.test(value);
}

type Rates = Pick<AsidePreview, 'input_cost_per_mtok' | 'output_cost_per_mtok' | 'provider' | 'pricing_unknown'>;

export function validReviewRates(rates: Rates): boolean {
  return (rates.pricing_unknown === undefined || typeof rates.pricing_unknown === 'boolean') &&
    [rates.input_cost_per_mtok, rates.output_cost_per_mtok].every((n) => Number.isFinite(n) && n >= 0);
}

/** Both approval dialogs display native evidence only. Older hosts with two
 * zero rates cannot distinguish a verified free route from missing pricing. */
export function reviewRates(rates: Rates): string {
  const { input_cost_per_mtok: input, output_cost_per_mtok: output, pricing_unknown } = rates;
  if (!validReviewRates(rates) || pricing_unknown ||
      (input === 0 && output === 0 && (pricing_unknown !== false || rates.provider !== 'openrouter'))) {
    return 'Catalog pricing is unavailable. Provider charges or plan limits may apply.';
  }
  return `Catalog rates per million tokens · ${formatTokenRate(input)} input · ${formatTokenRate(output)} output. Provider charges may vary.`;
}

/** Display the exact native body. Reject incomplete, malformed or off-owner
 * replies before showing any text, especially if excerpts were disabled. */
export function validAsidePreview(
  preview: AsidePreview, target: AsideTarget, question: string, include: boolean,
  history: readonly SideExchange[] = [],
): boolean {
  if (!preview || preview.session_id !== target.chat.session_id ||
      preview.provider !== target.provider || preview.model !== target.chat.model ||
      typeof preview.review_id !== 'string' || !/^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(preview.review_id) ||
      !Number.isInteger(preview.excerpts) || preview.excerpts < 0 || preview.excerpts > (include ? 6 : 0) ||
      !Number.isInteger(preview.output_limit) || preview.output_limit < 1 || preview.output_limit > 1024 ||
      !validReviewRates(preview) ||
      !safeAsideAnswer(preview.body) || encoder.encode(preview.body).length > 8192) return false;
  const { exchanges = 0 } = preview;
  if (!Number.isInteger(exchanges) || exchanges < (history.length ? 1 : 0) ||
      exchanges > Math.min(6, history.length)) return false;
  let head = 'Side question: ' + JSON.stringify(question);
  // A follow-up may use a suffix of the visible transcript. Reject any
  // omitted latest answer, reordered pair or extra text, even on retry.
  if (exchanges) {
    head += '\n\nPrevious side exchanges, oldest first:';
    for (const pair of history.slice(-exchanges)) {
      head += '\nuser: ' + JSON.stringify(pair.question) + '\nassistant: ' + JSON.stringify(pair.answer);
    }
  }
  if (!preview.excerpts) return preview.body === head;
  const prefix = head + '\n\nVisible chat excerpts, oldest first:\n';
  if (!preview.body.startsWith(prefix)) return false;
  const rows = preview.body.slice(prefix.length).split('\n');
  return rows.length === preview.excerpts && rows.every((row) => {
    const pair = /^(?:user|assistant): (".*")$/u.exec(row);
    if (!pair) return false;
    try {
      const value: unknown = JSON.parse(pair[1]);
      return safeAsideAnswer(value) && JSON.stringify(value) === pair[1];
    } catch {
      return false;
    }
  });
}

// Backend validation failures are fixed text. Unknown bridge/provider
// errors may contain sensitive request details and must stay opaque.
const publicErrors = new Set([
  'The chat or its settings changed. Review your question again.',
  'This text could not be shared safely. Check for protected values or control characters.',
  'Side questions are blocked by the current permissions.',
  'Finish the pending decision or side question first.',
  'This question is too long for the active model.',
  'This side question does not fit the active model.',
  'The last side exchange cannot be included safely in this request. Shorten the question or start a new one.',
  'The answer timed out. The provider may have charged for this request.',
]);

export function asideFailure(reason: unknown, sent: boolean) {
  if (typeof reason === 'string' && publicErrors.has(reason)) return reason;
  return sent ? 'No complete answer was available. A provider charge may still apply.'
    : 'Could not verify the request. Review the question and try again.';
}
