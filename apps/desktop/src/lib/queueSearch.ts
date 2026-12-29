import type { QueueTarget, SteerTurn } from '../contract';
import {
  canReturnToDraft, canSteerQueued, MAX_QUEUE_ITEMS, MAX_QUEUE_PROMPT_LENGTH, queuedQuestionStart,
  plainSteerText, queuedRecall, sameQueueTarget, type QueuedPrompt,
} from './followups';
import { ordinaryPrompt } from './promptHistory';

export interface QueueSource {
  items: readonly QueuedPrompt[];
  owner: QueueTarget;
  turn?: SteerTurn;
}

export interface QueueChoice {
  item: QueuedPrompt;
  position: number;
  text: string;
  review: boolean;
}

export type SelectQueued = (choice: QueueChoice, action: 'edit' | 'review') => void;

export interface FirstQueuedEdit {
  item: QueuedPrompt;
  start: (field: HTMLTextAreaElement) => boolean;
}

// The shortcut addresses slot one, never the first search hit. Leave
// quoted questions, command expansions and uncertain deliveries to review.
export function firstQueueChoice(source: QueueSource): QueueChoice | undefined {
  const { items, owner } = source;
  const first = items[0];
  if (!first || items.length > MAX_QUEUE_ITEMS || first.quotePreview ||
      items.some((item, index) => item.sending || item.delivery || !sameQueueTarget(item.target, owner) ||
        (index > 0 && item.id === first.id))) return;
  const choice = queueChoices({ ...source, items: [first] })[0];
  if (choice && plainSteerText(choice.text) && ordinaryPrompt(first.text) === choice.text &&
      !/^[\s\p{Cc}\p{Cf}\u2065]*(?:[!/]|$)/u.test(choice.text)) return choice;
}

// Search only the question the user supplied. Even matching on hidden
// context, command expansions or a credential could disclose their text.
export function queueChoices({ items, owner, turn }: QueueSource): QueueChoice[] {
  if (owner.kind !== 'chat' || items.length > MAX_QUEUE_ITEMS) return [];
  const rows: QueueChoice[] = [];
  for (const [index, item] of items.entries()) {
    if (!item.id || item.delivery || item.sending || item.overrides ||
        !sameQueueTarget(item.target, owner) || items.some((row, i) => i !== index && row.id === item.id) ||
        typeof item.text !== 'string' || item.text.length > MAX_QUEUE_PROMPT_LENGTH) continue;
    const start = queuedQuestionStart(item, owner);
    const review = !!turn && canSteerQueued(item, turn);
    if (item.quotePreview && start === undefined) continue;
    const text = start !== undefined || review || canReturnToDraft(item)
      ? ordinaryPrompt(item.text.slice(start)) : queuedRecall(item, owner);
    if (text) rows.push({ item, position: index + 1, text, review });
  }
  return rows;
}

/** Recheck the exact slot, object, text and action. An unavailable review
 * must never fall through to editing another row or the same prompt. */
export function currentQueueChoice(source: QueueSource, choice: QueueChoice) {
  const item = source.items[choice.position - 1];
  if (!item || item !== choice.item || source.items.length > MAX_QUEUE_ITEMS ||
      source.items.some((row, index) => index + 1 !== choice.position && row.id === item.id)) return false;
  const next = queueChoices({ ...source, items: [item] })[0];
  return !!next && next.text === choice.text && next.review === choice.review;
}
