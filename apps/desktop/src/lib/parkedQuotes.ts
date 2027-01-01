import { savedQuoteTime, type TurnView } from './ledger';
import {
  capQuoteText, MAX_QUOTES, MAX_QUOTE_CHARS, normalizeQuoteText, turnAssistantQuoteMessageId,
  MAX_FILE_CONTEXT_CHARS, MAX_QUOTE_DETAIL_CHARS, normalizeQuoteDetail, normalizeQuoteTextForSource,
  validQuoteComment, type MessageQuote,
} from './messageQuotes';
import { attachmentDigest } from './recordings';
import { containsRenderedQuote } from './renderedQuote';
import { draftTarget } from './requestDraft';
import { isPrivateCommand, isPrivatePrefix } from './secretCommands';
import { normalizeSessionId } from './sessionMentions';
import { bindDetachedExcerpt, isDetachedExcerpt, type ExcerptOwner } from './sourceCommentQuotes';
import { validAccessWorkspace } from './workspaceAccess';
import type { WorkbenchState } from './workbench';

type Source = Pick<WorkbenchState, 'activeSession' | 'workspacePath'> &
  Partial<Pick<WorkbenchState, 'turns' | 'activeSessionId'>>;

export interface ParkedQuotes {
  readonly cards: readonly MessageQuote[];
}

const proofs = new WeakMap<MessageQuote, Promise<string | null>>();
// Every restored card needs a direct Send. Only copies created here get
// this marker, never an original live selection or a deserialized card.
const held = new WeakSet<MessageQuote>();
// A held row retains its complete ordered set, even when it has no file
// tray. Individual cards can still be edited or removed after Restore.
const heldSets = new WeakSet<readonly MessageQuote[]>();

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

// Capture only what the user deliberately added, never the viewer,
// permission, complete file, comment record, diff or a navigation handle.
type Excerpt = Readonly<Pick<MessageQuote, 'id' | 'role' | 'text' | 'detail' | 'comment'> & { owner: ExcerptOwner }>;
const excerpts = new WeakMap<MessageQuote, Excerpt>();

export function rememberAddedExcerpt(card: MessageQuote, board: Source) {
  const { activeSession: chat, workspacePath: workspace } = board;
  const { id: key, role, text, detail } = card;
  const file = role === 'file' || role === 'file-comment';
  if ((!file && role !== 'review' && role !== 'review-comment') || card.turnId !== '' || card.messageId !== null ||
      card.comment !== undefined || card.commentDraft !== undefined || !chat || !id(chat.id) ||
      board.activeSessionId !== chat.id || chat.parent_id !== null || !Number.isSafeInteger(chat.created_at) ||
      chat.created_at <= 0 || !validAccessWorkspace(workspace)) return;
  const limit = file ? MAX_FILE_CONTEXT_CHARS : MAX_QUOTE_CHARS;
  if (!text || text.length > limit * 2 || !safe(text) || normalizeQuoteTextForSource(role, text) !== text ||
      Array.from(text).length > limit || !detail || detail.length > MAX_QUOTE_DETAIL_CHARS * 2 ||
      !safe(detail) || normalizeQuoteDetail(detail, role) !== detail) return;
  const owner = Object.freeze({ workspace, session: chat.id, created: chat.created_at });
  excerpts.set(card, Object.freeze({ owner, id: key, role, text, detail }));
}

function addedExcerpt(card: MessageQuote) {
  const old = excerpts.get(card);
  return old && old.id === card.id && old.role === card.role && old.text === card.text &&
    old.detail === card.detail && old.comment === card.comment && card.turnId === '' && card.messageId === null
    ? old : undefined;
}

function currentExcerpt(card: MessageQuote, board: Source) {
  const old = addedExcerpt(card);
  const chat = board.activeSession;
  return old && chat && chat.parent_id === null && chat.id === board.activeSessionId &&
    chat.id === old.owner.session && chat.created_at === old.owner.created && board.workspacePath === old.owner.workspace
    ? old : undefined;
}

function source(card: MessageQuote, board: Source) {
  const { activeSession: chat, turns, workspacePath } = board;
  if (!turns || !chat || !id(card.messageId) ||
      (board.activeSessionId !== undefined && board.activeSessionId !== chat.id)) return null;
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
  if (card.layout === 'code') {
    // A rendered excerpt or a whitespace-equivalent line can't prove
    // the literal content of the selected code.
    if (card.role !== 'assistant' || !parts.some(([owner, text]) =>
      owner === card.messageId && text.replace(/\r\n?/g, '\n').includes(card.text))) return null;
  } else {
    const visible = normalizeQuoteText(raw);
    const rendered = capQuoteText(visible) !== card.text &&
      !parts.some(([owner, text]) => owner === card.messageId && normalizeQuoteText(text).includes(card.text));
    if (rendered && (card.role !== 'assistant' ||
        !parts.some(([owner, text]) => owner === card.messageId && containsRenderedQuote(text, card.text)))) return null;
  }
  return JSON.stringify([workspacePath, chat.id, chat.created_at, card.role, card.layout, card.text, card.turnId,
    request.createdAt, card.messageId, posted, parts]);
}

/** Capture at the original quote action. A later switch must not adopt
 * a new message body that happens to contain the same selection. */
export function rememberQuoteOrigin(card: MessageQuote, board: Source) {
  const origin = source(card, board);
  if (origin) proofs.set(card, attachmentDigest(origin));
  else proofs.delete(card);
}

export function inheritQuoteOrigin(before: MessageQuote, after: MessageQuote | undefined) {
  if (!after || before.id !== after.id || before.role !== after.role || before.layout !== after.layout ||
      before.detail !== after.detail ||
      before.turnId !== after.turnId || before.messageId !== after.messageId || before.text !== after.text) return;
  const old = addedExcerpt(before);
  if (old) {
    if (after.comment !== old.comment && (before.commentDraft === undefined || after.commentDraft !== undefined ||
        (before.commentDraft.replace(/\r\n?/g, '\n').trim() || undefined) !== after.comment)) return;
    excerpts.set(after, after.comment === old.comment ? old : Object.freeze({ ...old, comment: after.comment }));
    if (isDetachedExcerpt(before)) bindDetachedExcerpt(after, old.owner);
  }
  const proof = proofs.get(before);
  if (proof) proofs.set(after, proof);
  if (held.has(before)) held.add(after);
}

function checked(card: MessageQuote, board: Source) {
  const original = proofs.get(card);
  const current = original && source(card, board);
  if (!original || !current) return null;
  return Promise.all([original, attachmentDigest(current)])
    .then(([before, after]) => before === after ? before : null);
}

/** Omit the entire set on a missing, mid-edit, transient, or ambiguous
 * quotation. A valid tray of attachments remains independently usable. */
export function parkQuotes(quotes: readonly MessageQuote[] | undefined, board: Source): ParkedQuotes | undefined {
  if (!quotes?.length || quotes.length > MAX_QUOTES) return;
  const cards: MessageQuote[] = [];
  for (const card of quotes) {
    const { id, role, layout, text, messageId, turnId, detail, comment, commentDraft } = card;
    if (commentDraft !== undefined || !/^quote-[1-9]\d{0,15}$/.test(id) ||
        (comment !== undefined && (!validQuoteComment(comment) || !safe(comment))) ||
        cards.some(saved => saved.id === id ||
          (saved.text === text && saved.role === role && saved.detail === detail))) return;
    const excerpt = currentExcerpt(card, board);
    if (excerpt) {
      const saved = Object.freeze({ id, role, text, detail, turnId, messageId, ...(comment !== undefined && { comment }) });
      excerpts.set(saved, excerpt);
      bindDetachedExcerpt(saved, excerpt.owner);
      cards.push(saved);
      continue;
    }
    if ((role !== 'user' && role !== 'assistant') || detail !== undefined || !text ||
        text.length > 2 * MAX_QUOTE_CHARS || !safe(text) || normalizeQuoteTextForSource(role, text, layout) !== text ||
        Array.from(text).length > MAX_QUOTE_CHARS) return;
    const proof = checked(card, board);
    if (!proof) return;
    const saved = Object.freeze({
      id, role, text, turnId, messageId, ...(layout && { layout }), ...(comment !== undefined && { comment }),
    });
    proofs.set(saved, proof);
    cards.push(saved);
  }
  // A raw substring can be a link label or a sentence whose context
  // changed. Recheck the whole source at Send even after a chat switch.
  for (const card of cards) held.add(card);
  return Object.freeze({ cards: Object.freeze(cards) });
}

export async function verifyParkedQuotes(saved: ParkedQuotes, board: Source) {
  if (!saved.cards.length || saved.cards.length > MAX_QUOTES) return false;
  const results = await Promise.all(saved.cards.map(card =>
    isDetachedExcerpt(card) ? !!currentExcerpt(card, board) : checked(card, board)));
  return results.every(Boolean);
}

/** A cheap render-time gate. Hashes are compared only at user actions,
 * never for every token of the unrelated streaming reply. */
export function canHoldQuotes(cards: readonly MessageQuote[]) {
  return cards.length > 0 && cards.length <= MAX_QUOTES && cards.every(card =>
    (addedExcerpt(card) || (proofs.has(card) && card.detail === undefined)) && card.commentDraft === undefined &&
    (card.comment === undefined || (validQuoteComment(card.comment) && safe(card.comment))));
}

export async function holdQuotes(cards: readonly MessageQuote[], board: Source) {
  if (!canHoldQuotes(cards)) return;
  const saved = parkQuotes(cards, board);
  if (!saved) return;
  const results = await Promise.all(saved.cards.map(card => isDetachedExcerpt(card) || proofs.get(card)));
  if (!results.every(Boolean)) return;
  heldSets.add(saved.cards);
  return saved.cards;
}

export function originalHeldQuotes(cards: readonly MessageQuote[]) {
  return heldSets.has(cards);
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
    if (addedExcerpt(card)) return !!currentExcerpt(card, before) && !!currentExcerpt(card, after);
    const original = a.find(turn => turn.id === card.turnId);
    const live = b.filter(turn => turn.id === card.turnId);
    return !!original && live.length === 1 && original === live[0];
  });
}
