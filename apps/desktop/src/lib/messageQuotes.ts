// T46: pure helpers behind quoting transcript text into the composer.
//
// A quote is a small in-memory record of a passage the user selected (or a
// whole message they picked from the message context menu): its role, the
// normalized/capped text, the turn it came from and the persisted message id
// when one exists. Quotes are *not* OpenCode's full annotations system: this
// is transcript quoting only (no browser/terminal/review annotations, no file
// line comments, no per-quote comment thread).
//
// No React/DOM/Tauri here so the normalization, caps, dedupe/limit rules,
// composer send rule, prompt formatting and floating-button placement are all
// unit-testable in isolation.

import type { TurnView } from './ledger';

export type QuoteRole = 'user' | 'assistant';

/** What a capture surface hands to App before an id is assigned. */
export interface QuoteDraft {
  role: QuoteRole;
  text: string;
  /** Ledger turn id (`TurnView.id`) the passage belongs to. */
  turnId: string;
  /** Persisted message id when known; null for optimistic/streaming turns. */
  messageId: string | null;
}

/** One quote card attached to the composer. */
export interface MessageQuote extends QuoteDraft {
  id: string;
}

/** Maximum number of quote cards attached to one composer. */
export const MAX_QUOTES = 3;
/** Per-quote cap (after normalization), including the ellipsis when truncated. */
export const MAX_QUOTE_CHARS = 1200;
/** Appended when a quote is capped; never counted twice. */
export const QUOTE_ELLIPSIS = '…';
/** Header the model sees before the blockquote(s) in the composed prompt. */
export const QUOTE_CONTEXT_HEADER = 'Quoted context:';

/** User-facing copy (kept short; the T21 copy rule is minimal and literal). */
export const QUOTE_COPY = {
  action: 'Quote',
  quoteMessage: 'Quote message',
  quoteSelection: 'Quote selection',
  remove: 'Remove quote',
  clearAll: 'Clear all',
  context: 'Quoted context',
  limit: 'Up to 3 quotes.',
  duplicate: 'Already quoted.',
} as const;

/** Toast shown when a fourth quote would exceed the cap. */
export const QUOTE_LIMIT_TOAST = QUOTE_COPY.limit;
/** Toast shown when the same passage (same role+text) is quoted again. */
export const QUOTE_DUPLICATE_TOAST = QUOTE_COPY.duplicate;

/** Composer placeholders while quote cards are attached but no prompt is typed. */
export const COMPOSER_QUOTE_PLACEHOLDER = 'Add a question about this quote…';
export const COMPOSER_QUOTE_QUEUE_PLACEHOLDER = 'Add a follow-up about this quote…';

/** Estimated floating Quote button size used for viewport placement. */
export const QUOTE_BUTTON_WIDTH = 76;
export const QUOTE_BUTTON_HEIGHT = 30;

/**
 * Moderate whitespace normalization for a captured passage:
 *  - CRLF / CR → LF and NBSP → space;
 *  - runs of spaces/tabs collapse to one space and each line is trimmed;
 *  - leading/trailing blank lines disappear and 2+ blank lines collapse to one.
 *
 * It is deliberately not a Markdown/Escape sanitizer: the composer's
 * `composePromptWithQuotes` blockquote-prefixes every line (including blank
 * ones) so quoted text can never end the quote early or read as the user's own
 * words. The user prompt itself is appended verbatim after a blank line.
 */
export function normalizeQuoteText(raw: string): string {
  if (typeof raw !== 'string') return '';
  return raw
    .replace(/\r\n?/g, '\n')
    .replace(/\u00a0/g, ' ')
    .split('\n')
    .map((line) => line.replace(/[ \t\f\v]+/g, ' ').trim())
    .join('\n')
    .replace(/\n{3,}/g, '\n\n')
    .trim();
}

/**
 * Cap a normalized passage to `max` characters (code points, so an emoji is
 * never split), appending `…` when truncated. The final text is at most `max`
 * code points including the ellipsis.
 */
export function capQuoteText(text: string, max: number = MAX_QUOTE_CHARS): string {
  const limit = Math.max(2, Number.isFinite(max) ? Math.trunc(max) : MAX_QUOTE_CHARS);
  const chars = Array.from(text);
  if (chars.length <= limit) return text;
  return `${chars.slice(0, limit - 1).join('').trimEnd()}${QUOTE_ELLIPSIS}`;
}

/** Display label for a quote's source (`User` / `Assistant`). */
export function quoteRoleLabel(role: QuoteRole): 'User' | 'Assistant' {
  return role === 'user' ? 'User' : 'Assistant';
}

/** Card source copy (`Quoted from User` / `Quoted from Assistant`). */
export function quoteSourceLabel(role: QuoteRole): string {
  return `Quoted from ${quoteRoleLabel(role)}`;
}

export type QuoteAddReason = 'added' | 'empty' | 'duplicate' | 'limit';

export interface QuoteAddResult {
  quotes: readonly MessageQuote[];
  added: boolean;
  reason: QuoteAddReason;
  quote?: MessageQuote;
}

export interface AddQuoteOptions {
  /** Caller-assigned unique id for the new card. */
  id: string;
  /** Override the cap (tests / future settings); defaults to `MAX_QUOTES`. */
  maxQuotes?: number;
  /** Override the per-quote cap; defaults to `MAX_QUOTE_CHARS`. */
  maxChars?: number;
}

/**
 * Add one normalized/capped quote to the list.
 *
 * Rules (all pure, deterministic):
 *  - blank/whitespace-only text is rejected (`empty`);
 *  - the same role + normalized text already present is rejected (`duplicate`);
 *  - a full list (default 3) is rejected (`limit`) — the caller toasts
 *    `Up to 3 quotes.`;
 *  - otherwise the new list is returned with the caller-provided id.
 *
 * When nothing is added the input array reference is returned unchanged.
 */
export function addMessageQuote(
  quotes: readonly MessageQuote[],
  draft: QuoteDraft,
  options: AddQuoteOptions,
): QuoteAddResult {
  const maxQuotes = Math.max(1, options.maxQuotes ?? MAX_QUOTES);
  const maxChars = options.maxChars ?? MAX_QUOTE_CHARS;
  const text = capQuoteText(normalizeQuoteText(draft.text), maxChars);
  if (text.length === 0) return { quotes, added: false, reason: 'empty' };
  if (quotes.some((quote) => quote.role === draft.role && quote.text === text)) {
    return { quotes, added: false, reason: 'duplicate' };
  }
  if (quotes.length >= maxQuotes) return { quotes, added: false, reason: 'limit' };
  const quote: MessageQuote = {
    id: options.id,
    role: draft.role,
    text,
    turnId: draft.turnId,
    messageId: draft.messageId,
  };
  return { quotes: [...quotes, quote], added: true, reason: 'added', quote };
}

/** Remove one card by id; unknown ids return the same array reference. */
export function removeMessageQuote(
  quotes: readonly MessageQuote[],
  id: string,
): readonly MessageQuote[] {
  const next = quotes.filter((quote) => quote.id !== id);
  return next.length === quotes.length ? quotes : next;
}

/**
 * Format one quote as a reply-style blockquote: role on the first line, every
 * following line prefixed with `>`, blank lines kept inside the quote as a bare
 * `>` (so they cannot split it). Returns '' for blank text.
 */
export function formatQuoteBlock(role: QuoteRole, text: string): string {
  const normalized = normalizeQuoteText(text);
  if (normalized.length === 0) return '';
  const label = quoteRoleLabel(role);
  return normalized
    .split('\n')
    .map((line, index) => {
      if (line.length === 0) return '>';
      return index === 0 ? `> [${label}] ${line}` : `> ${line}`;
    })
    .join('\n');
}

/**
 * Compose the text that is actually sent to the model and stored as the user
 * message:
 *
 *   Quoted context:
 *   > [Assistant] first line
 *   > second line
 *
 *   > [User] another quote
 *
 *   <user prompt>
 *
 * The header appears once; each quote is its own blockquote block separated by
 * a blank line. With no valid quote the prompt is returned **unchanged** (so
 * ordinary sends keep their exact historical payload). An empty/whitespace
 * prompt yields only the quoted-context block (image-only sends can carry
 * quotes). At most `MAX_QUOTES` blocks are included and every block is
 * normalized/capped, bounding the quoted context to 3 × 1200 characters plus
 * the fixed header/role markers; the user's prompt is never truncated.
 */
export function composePromptWithQuotes(
  prompt: string,
  quotes: readonly MessageQuote[],
): string {
  const blocks: string[] = [];
  for (const quote of quotes.slice(0, MAX_QUOTES)) {
    const block = formatQuoteBlock(quote.role, capQuoteText(normalizeQuoteText(quote.text)));
    if (block.length > 0) blocks.push(block);
  }
  if (blocks.length === 0) return prompt;
  const context = `${QUOTE_CONTEXT_HEADER}\n${blocks.join('\n\n')}`;
  const body = typeof prompt === 'string' && prompt.trim().length > 0 ? prompt : '';
  return body.length > 0 ? `${context}\n\n${body}` : context;
}

/**
 * Whether the composer has sendable content. Quotes do NOT make a prompt
 * sendable on their own: the pre-existing text-or-image rule wins, so a
 * quote-only composer keeps Send disabled and shows the quote placeholder
 * (`Add a question about this quote…`). Composer `hasText`/Enter handling,
 * `canSend`, the App's send guard and `handleQueueDraft` all agree on this.
 */
export function hasSendablePrompt(prompt: string, imageCount: number): boolean {
  const images = Number.isFinite(imageCount) ? Math.max(0, Math.trunc(imageCount)) : 0;
  return prompt.trim().length > 0 || images > 0;
}

/** Queueing is text-only (T23/T34): quotes alone cannot be queued. */
export function hasQueueablePrompt(prompt: string): boolean {
  return prompt.trim().length > 0;
}

/** The persisted user message id for a turn's request (null when optimistic). */
export function turnUserQuoteMessageId(turn: Pick<TurnView, 'request'>): string | null {
  const id = turn.request?.id;
  return typeof id === 'string' && id.length > 0 ? id : null;
}

/**
 * The persisted assistant message id to record with an assistant quote: the
 * last non-compaction prose/reasoning block or tool call that names one.
 * Unlike `turnAssistantAnchorMessageId` this never falls back to the user
 * request id — an assistant quote must not claim the user message as its
 * source anchor. Null when the turn is optimistic/streaming.
 */
export function turnAssistantQuoteMessageId(
  turn: Pick<TurnView, 'blocks' | 'tools'>,
): string | null {
  for (let index = turn.blocks.length - 1; index >= 0; index -= 1) {
    const block = turn.blocks[index];
    if (block.kind === 'compaction') continue;
    if (block.messageId.length > 0) return block.messageId;
  }
  for (let index = turn.tools.length - 1; index >= 0; index -= 1) {
    const messageId = turn.tools[index].messageId;
    if (typeof messageId === 'string' && messageId.length > 0) return messageId;
  }
  return null;
}

/**
 * Build the capture draft for a whole user/assistant message. `text` is the
 * message's plain text (request text, or assistant prose via `turnCopyText`);
 * the draft is normalized/capped later by `addMessageQuote`. Returns null when
 * the text is blank.
 */
export function messageQuoteDraft(
  turn: Pick<TurnView, 'id' | 'request' | 'blocks' | 'tools'>,
  role: QuoteRole,
  text: string,
): QuoteDraft | null {
  const normalized = normalizeQuoteText(text);
  if (normalized.length === 0) return null;
  return {
    role,
    text: normalized,
    turnId: turn.id,
    messageId: role === 'user' ? turnUserQuoteMessageId(turn) : turnAssistantQuoteMessageId(turn),
  };
}

// ---------------------------------------------------------------------------
// Floating selection Quote button placement
// ---------------------------------------------------------------------------

export interface QuoteAnchorRect {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

export interface QuoteButtonViewport {
  width: number;
  height: number;
}

export interface QuoteButtonPlacementOptions {
  /** Fixed button width estimate (px); defaults to 76. */
  width?: number;
  /** Fixed button height estimate (px); defaults to 30. */
  height?: number;
  /** Gap between selection and button (default 6). */
  gap?: number;
  /** Minimum viewport inset (default 8). */
  inset?: number;
}

export interface QuoteButtonPlacement {
  left: number;
  top: number;
  /** `right` = inline after the selection end; else flipped below/above. */
  side: 'right' | 'above' | 'below';
}

function clampFinite(value: number, min: number, max: number): number {
  const safeMin = Number.isFinite(min) ? min : 0;
  const safeMax = Number.isFinite(max) ? Math.max(safeMin, max) : safeMin;
  const safeValue = Number.isFinite(value) ? value : safeMin;
  return Math.min(Math.max(safeValue, safeMin), safeMax);
}

/**
 * Place the floating Quote button near the end of a selection, clamped inside
 * the viewport. It first tries sitting inline just after the selection's last
 * line (vertically centred on it), so the next line of prose is never covered;
 * when there is no room to the right it sits just below the selection, then
 * flips above near the bottom edge. Everything is finally clamped to the inset
 * so the button can never overflow at 940×640 or 1440×920. Pure geometry,
 * unit-tested.
 */
export function placeQuoteButton(
  anchor: QuoteAnchorRect,
  viewport: QuoteButtonViewport,
  options: QuoteButtonPlacementOptions = {},
): QuoteButtonPlacement {
  const width = Math.max(0, options.width ?? QUOTE_BUTTON_WIDTH);
  const height = Math.max(0, options.height ?? QUOTE_BUTTON_HEIGHT);
  const gap = Math.max(0, options.gap ?? 6);
  const inset = Math.max(0, options.inset ?? 8);
  const vw = Number.isFinite(viewport.width) ? Math.max(0, viewport.width) : 0;
  const vh = Number.isFinite(viewport.height) ? Math.max(0, viewport.height) : 0;
  const aLeft = Number.isFinite(anchor.left) ? anchor.left : 0;
  const aRight = Number.isFinite(anchor.right) ? anchor.right : aLeft;
  const aTop = Number.isFinite(anchor.top) ? anchor.top : 0;
  const aBottom = Number.isFinite(anchor.bottom) ? anchor.bottom : aTop;

  const maxLeft = Math.max(inset, vw - inset - width);
  const maxTop = Math.max(inset, vh - inset - height);
  // Preferred: inline right after the selection end, centred on that line.
  const inlineLeft = aRight + gap;
  if (inlineLeft + width <= vw - inset) {
    return {
      left: Math.round(clampFinite(inlineLeft, inset, maxLeft)),
      top: Math.round(clampFinite((aTop + aBottom) / 2 - height / 2, inset, maxTop)),
      side: 'right',
    };
  }
  const belowTop = aBottom + gap;
  const aboveTop = aTop - gap - height;
  const fitsBelow = belowTop + height <= vh - inset;
  const fitsAbove = aboveTop >= inset;
  let side: 'above' | 'below' = 'below';
  let desiredTop = belowTop;
  if (!fitsBelow && (fitsAbove || aboveTop > belowTop)) {
    side = 'above';
    desiredTop = aboveTop;
  }
  return {
    left: Math.round(clampFinite(aRight - width, inset, maxLeft)),
    top: Math.round(clampFinite(desiredTop, inset, maxTop)),
    side,
  };
}
