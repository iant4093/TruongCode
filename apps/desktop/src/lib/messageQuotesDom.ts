// T46 DOM helpers for transcript quoting, extended by T49 with Review diff
// selection resolution: resolve a live selection inside a turn to a quote draft
// (role + turn/message id + text), decide which part of a message a right-click
// landed in, derive a keyboard-triggered message menu target, and resolve a
// selection inside the Review diff pane to a `Review · <path>` quote draft.
// Pure rules live in `lib/messageQuotes.ts`; this module is the only one that
// reads the DOM and is covered by jsdom tests + Playwright QA.

import { reviewRangeDetail, type ReviewChunk } from './reviewQuoteRange';
import type { TurnView } from './ledger';
import {
  activateCommentOffer, liveCommentOffer, selectionComment, type CommentOffer,
} from './reviewSelectionComment';
import {
  normalizeQuoteTextForSource,
  normalizeQuotePassage,
  reviewQuoteDraft,
  type QuoteAnchorRect,
  type QuoteDraft,
  type QuoteRole,
} from './messageQuotes';

/** A selection resolved from the transcript, ready to become a quote draft. */
export interface SelectionQuote extends QuoteDraft {
  /** Normalized selected text (capped later by `addMessageQuote`). */
  text: string;
  /** Last visible line rect of the selection (viewport coords); null without layout. */
  rect: QuoteAnchorRect | null;
}

// React can reuse the same nodes for a fresh transcript. Keep the existing
// turn identity off the DOM and out of any quote subsequently added to chat.
const transcriptOwners = new WeakMap<Element, { key: string; turn: TurnView }>();
export function bindTranscriptOwner(article: HTMLElement, key: string, turn: TurnView) {
  transcriptOwners.set(article, { key, turn });
}

const transcriptRanges = new WeakMap<QuoteDraft, {
  article: Element; container: Element; owner?: string; turn?: TurnView;
  anchor: Node; from: number; focus: Node; to: number; raw: string;
  body: HTMLElement | null; bodyId?: string;
  code: Element | null;
}>();

export function sameTranscriptSelection(before: QuoteDraft, after: QuoteDraft): boolean {
  const a = transcriptRanges.get(before);
  const b = transcriptRanges.get(after);
  if (!a || !b || a.article !== b.article || a.container !== b.container || a.owner !== b.owner ||
      a.anchor !== b.anchor || a.from !== b.from || a.focus !== b.focus || a.to !== b.to ||
      a.raw !== b.raw || a.body !== b.body || a.bodyId !== b.bodyId || a.code !== b.code ||
      before.role !== after.role || before.turnId !== after.turnId ||
      before.messageId !== after.messageId) return false;
  if (a.turn === b.turn) return true;
  // Appending a live delta does not replace the prompt or an unchanged
  // passage in the same streaming reply. A new persisted row does.
  return !!a.turn?.request && a.turn.request === b.turn?.request &&
    (before.role === 'user' || (a.turn.status === 'streaming' && b.turn.status === 'streaming'));
}

/** Verify the original selection synchronously, before selectionchange or
 * a scheduled popover update can catch up with the latest gesture. */
export function currentTranscriptSelection(captured: QuoteDraft) {
  const current = resolveQuoteSelection();
  if (!current || !sameTranscriptSelection(captured, current)) return;
  return visibleTranscriptRange(current);
}

function visibleTranscriptRange(current: QuoteDraft) {
  const proof = transcriptRanges.get(current);
  if (!proof) return;
  if (!proof.article.isConnected || proof.body?.closest('details:not([open])')) return;
  if ([proof.anchor, proof.focus, proof.code].some(node => {
    if (!node) return false;
    const el = elementForNode(node);
    return !el || el.closest('[hidden], [inert], [aria-hidden="true"]') ||
      el.checkVisibility?.({ checkOpacity: true, checkVisibilityCSS: true }) === false;
  })) return;
  return proof;
}

/** Resume one selected question or answer on plain palette dismissal.
 * Never search by text. A repeated passage in a refreshed turn is distinct. */
export function captureTranscriptPaletteSelection(reader: HTMLElement | null) {
  if (!reader || reader.ownerDocument.activeElement !== reader) return;
  const doc = reader.ownerDocument;
  const selection = doc.getSelection();
  const quote = resolveQuoteSelection(selection);
  if (!selection || !quote?.messageId || !doc.hasFocus()) return;
  const proof = visibleTranscriptRange(quote);
  if (!proof?.turn || !proof.owner || !reader.contains(proof.article)) return;
  const { anchor, from, focus, to, article, container, turn } = proof;
  const body = quote.role === 'user' ? elementForNode(anchor)?.closest<HTMLElement>('.turn-bubble-text') : proof.body;
  if (!body || body.dataset.findMessageId !== quote.messageId || !body.contains(focus)) return;
  const folded = body.classList.contains('is-folded');
  const range = selection.getRangeAt(0).cloneRange();
  const { startContainer, startOffset, endContainer, endOffset } = range;
  // Browser selection text accounts for display whitespace. The DOM
  // Range is used only to check that the underlying source stayed put.
  const text = range.toString();
  let used = false;
  return () => {
    if (used) return;
    used = true;
    if (doc.activeElement !== reader || !doc.hasFocus() || doc.hidden || !selection.isCollapsed ||
        !reader.contains(article) || !article.contains(container) || !container.contains(body) ||
        !body.contains(anchor) || !body.contains(focus) || body.dataset.findMessageId !== quote.messageId ||
        body.classList.contains('is-folded') !== folded || !visibleTranscriptRange(quote)) return;
    const owner = transcriptOwners.get(article);
    if (!owner || owner.key !== proof.owner || (owner.turn !== turn &&
        !(quote.role === 'user' && turn.request && owner.turn.request === turn.request))) return;
    for (const node of [anchor, focus]) {
      const source = resolveQuoteAnchor(elementForNode(node));
      if (source?.container !== container || source.role !== quote.role ||
          source.turnId !== quote.turnId || source.messageId !== quote.messageId) return;
    }
    if (range.startContainer !== startContainer || range.startOffset !== startOffset ||
        range.endContainer !== endContainer || range.endOffset !== endOffset || range.toString() !== text) return;
    try { selection.setBaseAndExtent(anchor, from, focus, to); }
    catch { /* The browser discarded the range as the palette closed. */ }
  };
}

/** Which message zone a right-click target belongs to (for Quote message). */
export type MessageQuoteZone = 'user' | 'assistant' | 'none';

/**
 * Selection endpoints inside these elements are never quoted: inputs keep their
 * own edit menu, buttons/copy controls are not prose, and editable surfaces
 * must never leak text into a quote. `[data-quote-ignore]` is an escape hatch
 * for any future non-quotable transcript chrome.
 */
const QUOTE_EXCLUDED_SELECTOR =
  'button, input, textarea, select, [contenteditable="true"], [data-quote-ignore]';

/** Role containers rendered by TurnCard: user bubble + assistant feed. */
const QUOTE_ROLE_SELECTOR = '[data-quote-role]';

function elementForNode(node: Node | null): Element | null {
  if (!node) return null;
  if (typeof Element !== 'undefined' && node instanceof Element) return node;
  return node.parentElement ?? null;
}

function codeAtEndpoint(node: Node, offset: number) {
  const code = elementForNode(node)?.closest('code');
  if (code || !(node instanceof Text) || !node.length) return code;
  // WebKit may put the caret just outside an inline code span. Only
  // accept the immediately adjacent edge, contributing no prose bytes.
  const adjacent = offset === node.length ? node.nextSibling : offset === 0 ? node.previousSibling : null;
  return adjacent instanceof Element && adjacent.matches('code') ? adjacent : null;
}

export interface QuoteRoleAnchor {
  /** The role container (`.turn-bubble` / `.turn-feed`) the node sits in. */
  container: Element;
  role: QuoteRole;
  turnId: string;
  messageId: string | null;
}

/**
 * Resolve one DOM node to the transcript message it belongs to, or null when
 * it is outside a `[data-quote-role]` container inside a `.turn`, inside a
 * control/excluded element, or the attributes are missing/invalid.
 */
export function resolveQuoteAnchor(el: Element | null): QuoteRoleAnchor | null {
  if (!el) return null;
  if (el.closest(QUOTE_EXCLUDED_SELECTOR)) return null;
  const container = el.closest(QUOTE_ROLE_SELECTOR);
  if (!container) return null;
  const turn = container.closest('.turn');
  if (!turn) return null;
  const turnId = turn.getAttribute('data-turn-id') ?? '';
  if (turnId.length === 0) return null;
  const roleAttr = container.getAttribute('data-quote-role');
  if (roleAttr !== 'user' && roleAttr !== 'assistant') return null;
  const rawMessageId = container.getAttribute('data-quote-message-id');
  const messageId = rawMessageId !== null && rawMessageId.length > 0 ? rawMessageId : null;
  return { container, role: roleAttr, turnId, messageId };
}

function selectionRect(range: Range): QuoteAnchorRect | null {
  try {
    const rects =
      typeof range.getClientRects === 'function' ? Array.from(range.getClientRects()) : [];
    const usable = rects.filter(
      (rect) =>
        (rect.width > 0 || rect.height > 0) &&
        Number.isFinite(rect.left) &&
        Number.isFinite(rect.top) &&
        Number.isFinite(rect.right) &&
        Number.isFinite(rect.bottom),
    );
    const last = usable[usable.length - 1];
    if (last) {
      return { left: last.left, top: last.top, right: last.right, bottom: last.bottom };
    }
    const box = typeof range.getBoundingClientRect === 'function' ? range.getBoundingClientRect() : null;
    if (box && (box.width > 0 || box.height > 0)) {
      return { left: box.left, top: box.top, right: box.right, bottom: box.bottom };
    }
  } catch {
    // Detached ranges / environments without layout (jsdom): no rect.
  }
  return null;
}

/**
 * Resolve the current (or supplied) document selection to a transcript quote.
 *
 * Returns null when the selection is collapsed/empty, either endpoint is in an
 * input/button/excluded control, either endpoint is outside a `[data-quote-role]`
 * message container, or the selection spans two different messages (user ↔
 * assistant or turn ↔ turn) — a passage that crosses messages has no single
 * honest role/source. Text inside a message's code blocks, tool output,
 * reasoning or compaction summary resolves to that message's role (Assistant),
 * which is why the card only ever offers the role it can actually prove.
 */
export function resolveQuoteSelection(
  selectionArg?: Selection | null,
): SelectionQuote | null {
  const selection =
    selectionArg === undefined
      ? typeof window !== 'undefined'
        ? window.getSelection()
        : null
      : selectionArg;
  if (!selection || selection.rangeCount !== 1 || selection.isCollapsed || !selection.anchorNode || !selection.focusNode) return null;
  const from = elementForNode(selection.anchorNode);
  const to = elementForNode(selection.focusNode);
  const anchor = resolveQuoteAnchor(from);
  const focus = resolveQuoteAnchor(to);
  if (!anchor || !focus) return null;
  if (anchor.container !== focus.container) return null;
  if (anchor.role !== focus.role || anchor.turnId !== focus.turnId) return null;
  // The feed names the last reply, even for earlier progress, tools
  // or reasoning. Those selections are still useful as live quotes.
  // Only the selected reply itself can confirm the id for a later Hold.
  const article = anchor.container.closest('.turn')!;
  const owner = transcriptOwners.get(article);
  const start = anchor.role === 'assistant' ? from?.closest<HTMLElement>('.md-body') : null;
  const body = start && start === to?.closest('.md-body') ? start : null;
  const bodyId = body?.dataset.findMessageId;
  const parent = body?.parentElement;
  const direct = parent === anchor.container;
  const confirmed = direct && bodyId === anchor.messageId && (!owner || owner.turn.id === anchor.turnId);
  // Shiki splits one code node into many spans, including in an
  // expanded progress message. Preserve only the selected bytes.
  const code = body ? codeAtEndpoint(selection.anchorNode, selection.anchorOffset) : null;
  const progress = parent?.matches('details.turn-progress-message[open]') && parent.parentElement === anchor.container;
  const layout = code && (direct || progress) && code === codeAtEndpoint(selection.focusNode, selection.focusOffset)
    ? 'code' : undefined;
  const raw = selection.toString();
  const text = normalizeQuoteTextForSource(anchor.role, raw, layout);
  if (!text) return null;
  let rect: QuoteAnchorRect | null = null;
  try {
    rect = selectionRect(selection.getRangeAt(0));
  } catch {
    rect = null;
  }
  const quote: SelectionQuote = {
    role: anchor.role,
    text,
    ...(layout && { layout }),
    turnId: anchor.turnId,
    messageId: anchor.role === 'assistant' && !confirmed ? null : anchor.messageId,
    rect,
  };
  transcriptRanges.set(quote, {
    article, container: anchor.container, owner: owner?.key, turn: owner?.turn,
    body, bodyId, code: layout && code ? code : null,
    anchor: selection.anchorNode, from: selection.anchorOffset, focus: selection.focusNode, to: selection.focusOffset, raw,
  });
  return quote;
}

/**
 * Classify a message-menu right-click target for "Quote message":
 *  - `user` — anywhere in the user request row (the request text drives it);
 *  - `assistant` — assistant Markdown prose or streaming prose only (code
 *    blocks inside that prose count as part of the message; tool output,
 *    reasoning and compaction summaries do not — they only allow selection
 *    quotes);
 *  - `none` — everything else (tool-only output, notices, outside a turn).
 */
export function quoteMessageZone(target: Element | null): MessageQuoteZone {
  if (!target) return 'none';
  if (!target.closest('.turn')) return 'none';
  if (target.closest('.turn-request-row')) return 'user';
  const prose = target.closest('.md-body, .md-streaming');
  if (!prose) return 'none';
  if (!prose.closest('.turn-feed')) return 'none';
  if (prose.closest('.reasoning, .compaction-block, .turn-request-row')) return 'none';
  return 'assistant';
}

export interface KeyboardMessageMenuTrigger {
  /** Element to dispatch the synthetic `contextmenu` event on. */
  target: Element;
  x: number;
  y: number;
}

/**
 * Keyboard alternative for the message menu (Shift+F10 / ContextMenu key):
 * when a quotable selection exists inside a turn, target its anchor element at
 * the selection's end; otherwise, when focus is inside a turn (e.g. a link or
 * code copy button), target that message container so the menu still opens.
 * Returns null outside the transcript.
 */
export function keyboardMessageMenuTrigger(
  target: Element | null,
): KeyboardMessageMenuTrigger | null {
  const selection = typeof window !== 'undefined' ? window.getSelection() : null;
  const selectionQuote = resolveQuoteSelection(selection);
  if (selectionQuote && selection) {
    const anchorEl = elementForNode(selection.anchorNode);
    if (anchorEl) {
      const menuTarget =
        anchorEl.closest('.md-body, .md-streaming, .turn-bubble, .turn-bubble-text') ?? anchorEl;
      const rect = selectionQuote.rect;
      if (rect) {
        return { target: menuTarget, x: Math.round(rect.right), y: Math.round(rect.bottom) };
      }
      const fallback = menuTarget.getBoundingClientRect();
      return {
        target: menuTarget,
        x: Math.round(fallback.left + 16),
        y: Math.round(fallback.bottom),
      };
    }
  }
  if (!target) return null;
  const turn = target.closest('.turn');
  if (!turn) return null;
  const menuTarget = target.closest('.turn-bubble, .turn-feed') ?? turn;
  const rect = menuTarget.getBoundingClientRect();
  return {
    target: menuTarget,
    x: Math.round(rect.left + Math.min(16, Math.max(8, rect.width / 2))),
    y: Math.round(rect.bottom),
  };
}

/** Clear the live document selection (after a quote capture / on Esc). */
export function clearTranscriptSelection(): void {
  if (typeof window === 'undefined' || typeof window.getSelection !== 'function') return;
  try {
    window.getSelection()?.removeAllRanges();
    if (typeof document !== 'undefined') {
      // Browsers fire selectionchange asynchronously; dispatch once so the
      // floating button hides immediately even in environments that don't.
      document.dispatchEvent(new Event('selectionchange'));
    }
  } catch {
    // Best-effort: a missing selection API must never break quote capture.
  }
}

// ---------------------------------------------------------------------------
// T49 Review diff selection → Review quote draft
// ---------------------------------------------------------------------------

/** The Review diff pane (`ReviewPanel`) carries `data-review-diff` + the path. */
const REVIEW_QUOTE_SELECTOR = '[data-review-diff]';
/** Only the diff body is quotable (not the sticky path header or banners). */
const REVIEW_DIFF_BODY_SELECTOR = '.diff-view, .diff-raw';
/**
 * Diff text chunks quoted from a selected range. Line numbers (`.diff-ln`),
 * change signs (`.diff-sign`) and the rendered gutter are deliberately excluded
 * so the quote is the code/text the user selected, not the presentation chrome.
 */
const REVIEW_TEXT_CHUNK_SELECTOR = '.diff-text, .diff-hunk-head, .diff-nonl, .diff-raw';

/** A Review selection resolved to a quote draft (path in `detail`). */
export interface ReviewSelectionQuote extends QuoteDraft {
  /** Normalized selected diff text (capped later by `addMessageQuote`). */
  text: string;
  /** Last visible line rect of the selection (viewport coords); null without layout. */
  rect: QuoteAnchorRect | null;
}

interface ReviewSelectionAnchor {
  pane: Element;
  body: Element;
  chunk: Element;
}

function reviewSelectionAnchorForNode(node: Node | null): ReviewSelectionAnchor | null {
  const el = elementForNode(node);
  if (!el) return null;
  if (el.closest(QUOTE_EXCLUDED_SELECTOR)) return null;
  const chunk = el.closest(REVIEW_TEXT_CHUNK_SELECTOR);
  if (!chunk) return null;
  const pane = chunk.closest(REVIEW_QUOTE_SELECTOR);
  const body = chunk.closest(REVIEW_DIFF_BODY_SELECTOR);
  if (!pane || !body || pane.closest('[hidden], [inert]')) return null;
  // A stale range can still point into a diff that a file switch unmounted.
  if (typeof pane.isConnected === 'boolean' && !pane.isConnected) return null;
  if (body.closest(REVIEW_QUOTE_SELECTOR) !== pane) return null;
  return { pane, body, chunk };
}

// Keep the diff, its key handlers and the renderer in the lazy Review
// bundle. The shell asks only the focused, mounted pane for a return.
const reviewRanges = new WeakMap<HTMLElement, () => (() => void) | undefined>();

export function registerReviewPaletteSelection(pane: HTMLElement, capture: () => (() => void) | undefined) {
  reviewRanges.set(pane, capture);
  return () => {
    if (reviewRanges.get(pane) === capture) reviewRanges.delete(pane);
  };
}

export function captureReviewPaletteSelection(anchor: HTMLElement | null) {
  return anchor ? reviewRanges.get(anchor)?.() : undefined;
}

// Only the on-screen actions own these identities. A quote sent to the
// composer contains plain text and a short label, never a DOM reference.
const reviewOrigins = new WeakMap<QuoteDraft, {
  start: Node; end: Node; from: number; to: number; path: string; column: string | null;
  comment?: CommentOffer;
}>();

export function sameReviewSelection(previous: QuoteDraft, current: QuoteDraft): boolean {
  const a = reviewOrigins.get(previous);
  const b = reviewOrigins.get(current);
  return !!a && !!b && a.start === b.start && a.end === b.end && a.from === b.from && a.to === b.to &&
    a.path === b.path && a.column === b.column && previous.text === current.text && previous.detail === current.detail;
}

export function canCommentOnSelection(quote: QuoteDraft | null): boolean {
  return !!quote && liveCommentOffer(reviewOrigins.get(quote)?.comment);
}

export function sameReviewActions(previous: QuoteDraft, current: QuoteDraft) {
  return sameReviewSelection(previous, current) &&
    reviewOrigins.get(previous)?.comment?.owner === reviewOrigins.get(current)?.comment?.owner;
}

export function commentOnSelection(captured: QuoteDraft | null): boolean {
  if (!captured) return false;
  const current = resolveReviewQuoteSelection();
  if (!current || !sameReviewSelection(captured, current)) return false;
  const opened = activateCommentOffer(reviewOrigins.get(captured)?.comment, reviewOrigins.get(current)?.comment);
  if (opened) clearTranscriptSelection();
  return opened;
}

/** A split selection can cross the other column in DOM order. Resolve it
 * once so Copy and Quote use exactly the same chunks, including partial
 * highlighted tokens. Null means ordinary selection, [] an invalid one. */
function splitReviewChunks(range: Range): ReviewChunk[] | null {
  const start = elementForNode(range.startContainer);
  const end = elementForNode(range.endContainer);
  const view = start?.closest('[data-review-layout="split"]');
  if (!view && !end?.closest('[data-review-layout="split"]')) return null;
  const a = start?.closest(REVIEW_TEXT_CHUNK_SELECTOR);
  const b = end?.closest(REVIEW_TEXT_CHUNK_SELECTOR);
  if (!a && !b) return null;
  if (!view || !view.isConnected || !a || !b || !view.contains(b)) return [];
  if (a === b) return [{ element: a, text: a.hasAttribute('data-review-blank') ? '' : range.toString() }];
  const side = a.getAttribute('data-review-column');
  if ((side !== 'old' && side !== 'new') || b.getAttribute('data-review-column') !== side) return [];
  const chunks: ReviewChunk[] = [];
  for (const element of range.cloneContents().querySelectorAll(REVIEW_TEXT_CHUNK_SELECTOR)) {
    if (element.getAttribute('data-review-column') !== side && !element.matches('.diff-hunk-head')) continue;
    chunks.push({ element, text: element.hasAttribute('data-review-blank') ? '' : element.textContent ?? '' });
  }
  return chunks;
}

function joinChunks(chunks: ReviewChunk[]): string {
  return chunks.map((chunk) => chunk.text).join('\n');
}

export function splitReviewSelectionText(range: Range): string | null {
  try {
    const split = splitReviewChunks(range);
    return split === null ? null : joinChunks(split);
  } catch {
    return '';
  }
}

function collectReviewChunks(node: Node, chunks: ReviewChunk[]): void {
  if (node.nodeType !== 1) return;
  const element = node as Element;
  if (element.matches(REVIEW_TEXT_CHUNK_SELECTOR)) {
    chunks.push({ element, text: element.textContent ?? '' });
    return;
  }
  for (const child of Array.from(element.childNodes)) collectReviewChunks(child, chunks);
}

function reviewPassage(range: Range) {
  const split = splitReviewChunks(range);
  if (split !== null) return { text: normalizeQuotePassage(joinChunks(split)), chunks: split };
  const chunks: ReviewChunk[] = [];
  const start = elementForNode(range.startContainer)?.closest(REVIEW_TEXT_CHUNK_SELECTOR);
  if (start && start.contains(range.endContainer)) {
    chunks.push({ element: start, text: range.toString() });
  } else {
    const fragment = range.cloneContents();
    for (const child of Array.from(fragment.childNodes)) collectReviewChunks(child, chunks);
    if (!chunks.length) return { text: normalizeQuotePassage(fragment.textContent ?? ''), chunks };
  }
  return { text: normalizeQuotePassage(joinChunks(chunks)), chunks };
}

/** Select code and hunk text without line numbers, gutter signs or comments. */
export function extractReviewDiffSelectionText(range: Range): string {
  try {
    return reviewPassage(range).text;
  } catch {
    return '';
  }
}

/** Copy preserves indentation, blank lines and trailing spaces. Never fall
 * back to a fragment's textContent, which can include comment controls. */
export function copyReviewPassage(range: Range): string {
  try {
    return reviewPassage(range).chunks.map(({ element, text }) =>
      element.hasAttribute('data-review-blank') ? '' : text).join('\n');
  } catch {
    return '';
  }
}

/**
 * Resolve the current (or supplied) document selection to a Review quote when
 * both endpoints sit in diff text inside the same Review diff pane and file.
 *
 * Refused: collapsed/empty selections, selections outside the Review diff body
 * (transcript, terminal, sidebar, review header/file list, banners), a
 * selection spanning two diff panes, and selections touching an excluded
 * control. Include a single-side range only when every quoted line
 * can be mapped. Raw or ambiguous patches keep their ordinary path.
 */
export function resolveReviewQuoteSelection(
  selectionArg?: Selection | null,
): ReviewSelectionQuote | null {
  const selection =
    selectionArg === undefined
      ? typeof window !== 'undefined'
        ? window.getSelection()
        : null
      : selectionArg;
  if (!selection || selection.rangeCount !== 1 || selection.isCollapsed) return null;
  const anchor = reviewSelectionAnchorForNode(selection.anchorNode);
  const focus = reviewSelectionAnchorForNode(selection.focusNode);
  if (!anchor || !focus) return null;
  if (anchor.pane !== focus.pane || anchor.body !== focus.body) return null;
  let range: Range;
  let text: string;
  let detail: string | undefined;
  let chunks: ReviewChunk[];
  try {
    range = selection.getRangeAt(0);
    const passage = reviewPassage(range);
    text = passage.text;
    chunks = passage.chunks;
    detail = reviewRangeDetail(anchor.pane, anchor.body, range, chunks, text);
  } catch {
    return null;
  }
  if (text.length === 0) return null;
  const path = anchor.pane.getAttribute('data-review-path') ?? '';
  const draft = reviewQuoteDraft(text, detail ?? path);
  if (!draft) return null;
  let rect: QuoteAnchorRect | null = null;
  try {
    rect = selectionRect(range);
  } catch {
    rect = null;
  }
  const quote = { ...draft, text, rect };
  reviewOrigins.set(quote, {
    start: range.startContainer, end: range.endContainer, from: range.startOffset, to: range.endOffset,
    path, column: anchor.chunk.getAttribute('data-review-column'),
    comment: selectionComment(anchor.pane, anchor.body, range, chunks),
  });
  return quote;
}
