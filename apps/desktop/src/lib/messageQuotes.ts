// T46: pure helpers behind quoting transcript text into the composer.
// T49 extends the same quote pipeline to Terminal selections and Review diff
// selections: a quote's source (`role`) is now User / Assistant / Terminal /
// Review, with an optional detail (a Review file path; a terminal label) shown
// after a `·` in the card label and the composed prompt marker.
// T53 adds the `browser` source: selected in-app browser page text quotes as
// `Browser · <host>` (the detail is the page host).
// T77 adds the `review-comment` source: a saved inline Review line comment
// quotes as `Review comment · <path>:<line>` with the commented code line and
// the comment body. It shares the layout-preserving normalization of Review
// passages and the same cap/dedupe/limit/send pipeline.
// File context and saved line comments keep complete source lines and are
// rejected by the viewer if it would exceed its larger per-card cap.
//
// A quote is a small in-memory record of a passage the user selected (or a
// whole message they picked from the message context menu): its role, the
// normalized/capped text, the turn it came from and the persisted message id
// when one exists. The captured passage lives independently of the note.
//
// No React/DOM/Tauri here so the normalization, caps, dedupe/limit rules,
// composer send rule, prompt formatting and floating-button placement are all
// unit-testable in isolation.

import type { TurnView } from './ledger';
import { inheritReviewTarget } from './reviewCommentReveal';
import { inheritSourceQuote } from './sourceCommentQuotes';

/**
 * Where a quote was captured from: the T46 transcript roles plus T49 Terminal
 * and Review and T53 Browser. The field keeps its T46 name (`role`) on
 * `QuoteDraft` / `MessageQuote` for compatibility; `QuoteSource` is the clearer
 * alias.
 */
export type QuoteRole =
  | 'user'
  | 'assistant'
  | 'terminal'
  | 'file'
  | 'file-comment'
  | 'review'
  | 'review-comment'
  | 'browser';
export type QuoteSource = QuoteRole;
/** Transcript roles only: a message has an owning turn/message anchor. */
export type TranscriptQuoteRole = 'user' | 'assistant';

/** What a capture surface hands to App before an id is assigned. */
export interface QuoteDraft {
  role: QuoteRole;
  text: string;
  /** Preserve code layout only for an explicit selection in one assistant code node. */
  layout?: 'code';
  /** Ledger turn id (`TurnView.id`) the passage belongs to; '' for terminal/review. */
  turnId: string;
  /** Persisted message id when known; null for optimistic/streaming turns and terminal/review. */
  messageId: string | null;
  /**
   * Optional source detail (a Review file path / terminal label / Browser page
   * host) rendered after a `·`: `Review · src/foo.ts`, `Browser · example.com`.
   * Normalized/capped when added; transcript sources ignore it so the T46 draft
   * shapes stay unchanged.
   */
  detail?: string;
}

/** One quote card attached to the composer. */
export interface MessageQuote extends QuoteDraft {
  id: string;
  /** A separate user paragraph. Source surfaces can never supply this. */
  comment?: string;
  /** Present only in the live, in-memory editor. Never serialized. */
  commentDraft?: string;
}

/** Maximum number of quote cards attached to one composer. */
export const MAX_QUOTES = 3;
/** Per-quote cap (after normalization), including the ellipsis when truncated. */
export const MAX_QUOTE_CHARS = 1200;
/** Bound each annotation separately so it never takes space from evidence. */
export const MAX_QUOTE_COMMENT_CHARS = 1_200;
/** Source selections are explicit line ranges. Reject oversized selections in the viewer. */
export const MAX_FILE_CONTEXT_CHARS = 12_000;
function quoteLimit(role: QuoteRole): number {
  return role === 'file' || role === 'file-comment' ? MAX_FILE_CONTEXT_CHARS : MAX_QUOTE_CHARS;
}
/** Per-quote source-detail cap (review path / terminal label), including `…`. */
export const MAX_QUOTE_DETAIL_CHARS = 120;
/** Appended when a quote is capped; never counted twice. */
export const QUOTE_ELLIPSIS = '…';

/** Preserve the line reference even for very long relative paths. */
export function fileQuoteDetail(path: string, first: number, last: number): string {
  const range = ':' + first + (last === first ? '' : '-' + last);
  const name = Array.from(path);
  const space = MAX_QUOTE_DETAIL_CHARS - range.length;
  return (name.length > space ? '…' + name.slice(1 - space).join('') : path) + range;
}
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
/** T55: busy placeholder with quotes when Follow-up behavior = Steer (default). */
export const COMPOSER_QUOTE_STEER_PLACEHOLDER = 'Steer the agent about this quote…';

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
 * Lighter normalization for Terminal output and Review diff selections: keep
 * indentation and inner spacing (code layout and columns matter), while still
 * normalizing CRLF/NBSP, dropping trailing whitespace, outer blank lines and
 * collapsing 3+ newlines to one blank line. Capping is applied separately.
 */
export function normalizeQuotePassage(raw: string): string {
  if (typeof raw !== 'string') return '';
  const lines = raw
    .replace(/\r\n?/g, '\n')
    .replace(/\u00a0/g, ' ')
    .split('\n')
    .map((line) => {
      // A large diff may have a long indentation run before the first
      // token. Scan just the suffix once and keep the original indentation.
      let end = line.length;
      while (end && ' \t\f\v'.includes(line[end - 1]!)) end--;
      return line.slice(0, end);
    });
  let first = 0;
  let end = lines.length;
  while (first < end && !lines[first]!.trim()) first++;
  while (first < end && !lines[end - 1]!.trim()) end--;
  return lines.slice(first, end).join('\n').replace(/\n{3,}/g, '\n\n');
}

/**
 * Source-aware normalization: transcript prose uses the T46 moderate collapse
 * (runs of spaces/tabs collapse, each line trims), while Terminal/Review keep
 * layout via `normalizeQuotePassage`. Unknown sources fall back to prose.
 */
export function normalizeQuoteTextForSource(source: QuoteSource, raw: string, layout?: QuoteDraft['layout']): string {
  if (source === 'file' || source === 'file-comment' || (source === 'assistant' && layout === 'code')) {
    return raw.trim() ? raw.replace(/\r\n?/g, '\n') : '';
  }
  return source === 'terminal' || source === 'review' || source === 'review-comment'
    ? normalizeQuotePassage(raw)
    : normalizeQuoteText(raw);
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

const QUOTE_SOURCE_NAMES: Record<string, string> = {
  user: 'User',
  assistant: 'Assistant',
  terminal: 'Terminal',
  file: 'File',
  'file-comment': 'File comment',
  review: 'Review',
  'review-comment': 'Review comment',
  browser: 'Browser',
};

/**
 * Base display label for a quote's source (`User` / `Assistant` / `Terminal`
 * / `Review` / `Review comment` / `Browser`). Unknown sources fall back to
 * `Selection` rather than mislabelling a passage as a transcript role.
 */
export function quoteRoleLabel(role: QuoteRole): string {
  return QUOTE_SOURCE_NAMES[role] ?? 'Selection';
}

/**
 * Normalize an optional source detail (review file path / terminal label) to
 * one capped line. Blank/whitespace-only details become `undefined`.
 */
export function normalizeQuoteDetail(detail?: string | null, role?: QuoteRole): string | undefined {
  if (typeof detail !== 'string') return undefined;
  // Interior spaces can distinguish two filenames. Keep them in a single-line
  // path, including its range, from capture and deduplication through display.
  const path = role === 'file' || role === 'file-comment' || role === 'review' || role === 'review-comment';
  const oneLine = path && !/[\p{Cc}\p{Cs}\p{Bidi_Control}\u2028\u2029\ufeff]/u.test(detail)
    ? detail.trim() : detail.replace(/\s+/g, ' ').trim();
  if (oneLine.length === 0) return undefined;
  return capQuoteText(oneLine, MAX_QUOTE_DETAIL_CHARS);
}

/**
 * Source name with an optional detail: `Review · src/foo.ts`. Details are only
 * appended for non-transcript sources (User/Assistant cards stay exactly as
 * T46 rendered them); an empty detail leaves the base label.
 */
export function quoteSourceName(role: QuoteRole, detail?: string | null): string {
  const label = quoteRoleLabel(role);
  if (role === 'user' || role === 'assistant') return label;
  const normalized = normalizeQuoteDetail(detail, role);
  return normalized !== undefined ? `${label} · ${normalized}` : label;
}

/**
 * Card source copy (`Quoted from User`, `Quoted from Terminal`,
 * `Quoted from Review · src/foo.ts`, `Quoted from Browser · example.com`).
 */
export function quoteSourceLabel(role: QuoteRole, detail?: string | null): string {
  return `Quoted from ${quoteSourceName(role, detail)}`;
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
 *  - the same role + detail + normalized text already present is rejected
 *    (`duplicate`) — Review quotes of the same passage in two different files
 *    stay distinct; transcript quotes (no detail) keep T46 behaviour;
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
  const maxChars = options.maxChars ?? quoteLimit(draft.role);
  const layout = draft.role === 'assistant' && draft.layout === 'code' ? draft.layout : undefined;
  const text = capQuoteText(normalizeQuoteTextForSource(draft.role, draft.text, layout), maxChars);
  if (text.length === 0) return { quotes, added: false, reason: 'empty' };
  const detail =
    draft.role === 'user' || draft.role === 'assistant'
      ? undefined
      : normalizeQuoteDetail(draft.detail, draft.role);
  if (
    quotes.some(
      (quote) =>
        quote.role === draft.role &&
        quote.text === text &&
        (quote.detail ?? '') === (detail ?? ''),
    )
  ) {
    return { quotes, added: false, reason: 'duplicate' };
  }
  if (quotes.length >= maxQuotes) return { quotes, added: false, reason: 'limit' };
  const quote: MessageQuote = {
    id: options.id,
    role: draft.role,
    text,
    turnId: draft.turnId,
    messageId: draft.messageId,
    ...(layout && { layout }),
    ...(detail !== undefined ? { detail } : null),
  };
  inheritReviewTarget(draft, quote);
  inheritSourceQuote(draft, quote);
  return { quotes: [...quotes, quote], added: true, reason: 'added', quote };
}

export type QuoteCommentAction =
  | { type: 'open' | 'cancel' | 'save' }
  | { type: 'edit'; text: string };

export function validQuoteComment(text: string): boolean {
  // Count Unicode code points like quote text. Reject a large paste before
  // walking or copying the full string, and never split a surrogate pair.
  return typeof text === 'string' && text.length <= MAX_QUOTE_COMMENT_CHARS * 2 &&
    !/[\uD800-\uDFFF]/u.test(text) && Array.from(text).length <= MAX_QUOTE_COMMENT_CHARS;
}

export function editingQuoteComment(quotes: readonly MessageQuote[]): boolean {
  return quotes.some((quote) => quote.commentDraft !== undefined);
}

/** An edit is tied to the exact card revision. A late event from a previous
 * editor cannot reopen the card or overwrite a more recent edit. Every
 * accepted edit changes the list reference used by async submission guards. */
export function changeQuoteComment(
  quotes: readonly MessageQuote[],
  target: MessageQuote,
  action: QuoteCommentAction,
): readonly MessageQuote[] {
  if (!quotes.includes(target)) return quotes;
  const next = { ...target };
  if (action.type === 'open') {
    if (editingQuoteComment(quotes)) return quotes;
    next.commentDraft = target.comment ?? '';
  } else {
    if (target.commentDraft === undefined) return quotes;
    if (action.type === 'edit') {
      if (!validQuoteComment(action.text) || action.text === target.commentDraft) return quotes;
      next.commentDraft = action.text;
    } else {
      if (action.type === 'save') {
        if (!validQuoteComment(target.commentDraft)) return quotes;
        const text = target.commentDraft.replace(/\r\n?/g, '\n').trim();
        if (text) next.comment = text;
        else delete next.comment;
      }
      delete next.commentDraft;
    }
  }
  inheritReviewTarget(target, next);
  inheritSourceQuote(target, next);
  return quotes.map((quote) => quote === target ? next : quote);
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
 * Format one quote as a reply-style blockquote: source on the first line,
 * including an optional detail (`[Review · src/foo.ts]`), every
 * following line prefixed with `>`, blank lines kept inside the quote as a bare
 * `>` (so they cannot split it). Returns '' for blank text.
 */
export function formatQuoteBlock(
  role: QuoteRole,
  text: string,
  detail?: string | null,
  layout?: QuoteDraft['layout'],
): string {
  const normalized = normalizeQuoteTextForSource(role, text, layout);
  if (normalized.length === 0) return '';
  const label = quoteSourceName(role, detail);
  return normalized
    .split('\n')
    .map((line, index) => {
      if (line.length === 0 && index > 0) return '>';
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
 *   > [Review · src/foo.ts] another quote
 *
 *   <user prompt>
 *
 * The header appears once. Each quote is its own blockquote, followed by
 * the user's optional comment as a separate, unquoted paragraph. With no valid quote the prompt is returned **unchanged** (so
 * ordinary sends keep their exact historical payload). An empty/whitespace
 * prompt yields only the quoted-context block (image-only sends can carry
 * quotes). At most `MAX_QUOTES` blocks are included and every block is
 * bounded to 1,200 characters for passages or 12,000 for source ranges, plus
 * the fixed header/role markers; the user's prompt is never truncated.
 */
export function composePromptWithQuotes(
  prompt: string,
  quotes: readonly MessageQuote[],
): string {
  const blocks: string[] = [];
  for (const quote of quotes.slice(0, MAX_QUOTES)) {
    const block = formatQuoteBlock(
      quote.role,
      capQuoteText(normalizeQuoteTextForSource(quote.role, quote.text, quote.layout), quoteLimit(quote.role)),
      quote.detail,
      quote.layout,
    );
    if (!block) continue;
    const comment = quote.comment && validQuoteComment(quote.comment) ? quote.comment.trim() : '';
    blocks.push(comment ? block + '\n\n' + comment : block);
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
  if (turn.request?.report) return null;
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
  role: TranscriptQuoteRole,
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

/**
 * Build the capture draft for a Terminal output selection (`term.getSelection()`
 * — plain text, one line per terminal row). Layout is preserved by
 * `normalizeQuotePassage`; the shared `addMessageQuote` cap/dedupe/limit then
 * apply. Returns null for blank selections. `detail` is optional (the terminal
 * menu currently quotes without one, so the card reads `Quoted from Terminal`).
 */
export function terminalQuoteDraft(
  rawSelection: string,
  detail?: string | null,
): QuoteDraft | null {
  const text = normalizeQuotePassage(rawSelection);
  if (text.length === 0) return null;
  const normalizedDetail = normalizeQuoteDetail(detail);
  return {
    role: 'terminal',
    text,
    turnId: '',
    messageId: null,
    ...(normalizedDetail !== undefined ? { detail: normalizedDetail } : null),
  };
}

/**
 * Build the capture draft for a Review diff passage selected in the selected
 * file's diff pane. `path` becomes the source detail (`Review · src/foo.ts`);
 * a missing/blank path leaves plain `Review`. Returns null for blank text.
 */
export function reviewQuoteDraft(
  rawSelection: string,
  path?: string | null,
): QuoteDraft | null {
  const text = normalizeQuotePassage(rawSelection);
  if (text.length === 0) return null;
  const detail = normalizeQuoteDetail(path, 'review');
  return {
    role: 'review',
    text,
    turnId: '',
    messageId: null,
    ...(detail !== undefined ? { detail } : null),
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
