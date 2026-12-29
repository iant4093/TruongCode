import { savedQuoteTime, type TurnView } from './ledger';
import {
  capQuoteText, MAX_QUOTES, MAX_QUOTE_CHARS, normalizeQuoteText, turnAssistantQuoteMessageId,
  validQuoteComment, type MessageQuote,
} from './messageQuotes';
import { attachmentDigest } from './recordings';
import { draftTarget } from './requestDraft';
import { isPrivateCommand, isPrivatePrefix } from './secretCommands';
import { normalizeSessionId } from './sessionMentions';
import type { WorkbenchState } from './workbench';

type Source = Pick<WorkbenchState, 'activeSession' | 'workspacePath'> &
  Partial<Pick<WorkbenchState, 'turns'>>;

export interface ParkedQuotes {
  readonly cards: readonly MessageQuote[];
}

const proofs = new WeakMap<MessageQuote, Promise<string | null>>();
// Only a successful manual hold receives this provenance. An identical
// text card, queued prompt or deserialized object cannot recreate it.
const held = new WeakSet<MessageQuote>();

export function isHeldQuote(card: MessageQuote) {
  return held.has(card);
}

// Never retain a turn, a message body, or an annotation/file navigation
// capability. Bound the temporary input to the local digest too.
const MAX_SOURCE = 64 * 1024;
const id = (value: string | null): value is string =>
  !!value && value !== '00000000-0000-0000-0000-000000000000' && normalizeSessionId(value) === value;

function safe(value: string) {
  return !isPrivateCommand(value) && !isPrivatePrefix(value) &&
    !/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\p{Cs}\p{Bidi_Control}]/u.test(value);
}

function source(card: MessageQuote, board: Source) {
  const { activeSession: chat, turns, workspacePath } = board;
  if (!turns || !chat || !id(card.messageId)) return null;
  let found: TurnView | undefined;
  for (const turn of turns) {
    if (turn.id === card.turnId) {
      if (found) return null;
      found = turn;
    }
  }
  const request = found?.request;
  if (!found || found.status !== 'completed' || found.steerPending || !request || !id(request.id) ||
      card.turnId !== 'turn-' + request.id || request.text.length > MAX_SOURCE ||
      !draftTarget(request, chat, workspacePath) || (card.role !== 'user' && card.role !== 'assistant')) return null;
  const posted = savedQuoteTime(found, chat.id, card.role);
  if (posted === null || !Number.isSafeInteger(posted)) return null;

  // Assistant turns may contain several persisted message IDs. Bind all
  // visible prose in order, without including tool output or reasoning.
  const parts: [string, string][] = [];
  if (card.role === 'user') {
    if (request.id !== card.messageId) return null;
    parts.push([request.id, request.text]);
  } else {
    if (request.id === card.messageId ||
        turnAssistantQuoteMessageId(found) !== card.messageId) return null;
    let length = 0;
    for (const block of found.blocks) {
      if (block.kind !== 'text') continue;
      length += block.text.length;
      if (parts.length >= 256 || length > MAX_SOURCE || !id(block.messageId) || block.messageId === request.id) return null;
      parts.push([block.messageId, block.text]);
    }
    if (parts.at(-1)?.[0] !== card.messageId) return null;
  }
  const raw = parts.map(([, text]) => text).join('\n\n');
  if (!safe(raw)) return null;
  const visible = normalizeQuoteText(raw);
  if (capQuoteText(visible) !== card.text &&
      !parts.some(([owner, text]) => owner === card.messageId && normalizeQuoteText(text).includes(card.text))) return null;
  return [workspacePath, chat.id, chat.created_at, card.role, card.text, card.turnId,
    request.createdAt, card.messageId, posted, parts];
}

/** Capture at the original quote action. A later switch must not adopt
 * a new message body that happens to contain the same selection. */
export function rememberQuoteOrigin(card: MessageQuote, board: Source) {
  const origin = source(card, board);
  if (origin) proofs.set(card, attachmentDigest(JSON.stringify(origin)));
  else proofs.delete(card);
}

export function inheritQuoteOrigin(before: MessageQuote, after: MessageQuote | undefined) {
  const proof = proofs.get(before);
  if (proof && after && before.id === after.id && before.role === after.role &&
      before.turnId === after.turnId && before.messageId === after.messageId && before.text === after.text) {
    proofs.set(after, proof);
    if (held.has(before)) held.add(after);
  }
}

function checked(card: MessageQuote, board: Source) {
  const original = proofs.get(card);
  const current = original && source(card, board);
  if (!original || !current) return null;
  return Promise.all([original, attachmentDigest(JSON.stringify(current))])
    .then(([before, after]) => before === after ? before : null);
}

/** Omit the entire set on a missing, mid-edit, transient, or ambiguous
 * quotation. A valid tray of attachments remains independently usable. */
export function parkQuotes(quotes: readonly MessageQuote[] | undefined, board: Source): ParkedQuotes | undefined {
  if (!quotes?.length || quotes.length > MAX_QUOTES) return;
  const cards: MessageQuote[] = [];
  for (const card of quotes) {
    const { id, role, text, messageId, turnId, detail, comment, commentDraft } = card;
    if ((role !== 'user' && role !== 'assistant') || detail !== undefined || commentDraft !== undefined ||
        !/^quote-[1-9]\d{0,15}$/.test(id) || !text || text.length > 2 * MAX_QUOTE_CHARS ||
        !safe(text) || normalizeQuoteText(text) !== text || Array.from(text).length > MAX_QUOTE_CHARS ||
        (comment !== undefined && (!validQuoteComment(comment) || !safe(comment))) ||
        cards.some(saved => saved.id === id || (saved.text === text && saved.role === role))) return;
    const proof = checked(card, board);
    if (!proof) return;
    const saved = Object.freeze({ id, role, text, turnId, messageId, ...(comment !== undefined && { comment }) });
    proofs.set(saved, proof);
    if (held.has(card)) held.add(saved);
    cards.push(saved);
  }
  return Object.freeze({ cards: Object.freeze(cards) });
}

export async function verifyParkedQuotes(saved: ParkedQuotes, board: Source) {
  if (!saved.cards.length || saved.cards.length > MAX_QUOTES) return false;
  const results = await Promise.all(saved.cards.map(card => checked(card, board)));
  return results.every(Boolean);
}

/** A cheap render-time gate. Hashes are compared only at user actions,
 * never for every token of the unrelated streaming reply. */
export function canHoldQuotes(cards: readonly MessageQuote[]) {
  return cards.length > 0 && cards.length <= MAX_QUOTES && cards.every(card =>
    proofs.has(card) && card.commentDraft === undefined && card.detail === undefined &&
    (card.comment === undefined || (validQuoteComment(card.comment) && safe(card.comment))));
}

export async function holdQuotes(cards: readonly MessageQuote[], board: Source) {
  if (!canHoldQuotes(cards)) return;
  const saved = parkQuotes(cards, board);
  if (!saved) return;
  const results = await Promise.all(saved.cards.map(card => proofs.get(card)));
  if (!results.every(Boolean)) return;
  for (const card of saved.cards) held.add(card);
  return saved.cards;
}

export async function verifyHeldQuotes(cards: readonly MessageQuote[], board: Source) {
  return canHoldQuotes(cards) && cards.every(isHeldQuote) && verifyParkedQuotes({ cards }, board);
}

/** The running reply can change during a digest. Every quoted completed
 * turn must still be the very same unique turn in the same saved root. */
export function sameQuoteSources(cards: readonly MessageQuote[], before: Source, after: Source) {
  const owner = before.activeSession;
  if (!owner || !before.turns || !after.turns || before.workspacePath !== after.workspacePath ||
      after.activeSession?.id !== owner.id || after.activeSession.created_at !== owner.created_at ||
      owner.parent_id !== null || after.activeSession.parent_id !== null) return false;
  if (before.turns === after.turns) return true;
  const a = before.turns, b = after.turns;
  return cards.every(card => {
    const original = a.find(turn => turn.id === card.turnId);
    const live = b.filter(turn => turn.id === card.turnId);
    return !!original && live.length === 1 && original === live[0];
  });
}
