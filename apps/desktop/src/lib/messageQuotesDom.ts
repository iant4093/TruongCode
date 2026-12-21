// T46 DOM helpers for transcript quoting, extended by T49 with Review diff
// selection resolution: resolve a live selection inside a turn to a quote draft
// (role + turn/message id + text), decide which part of a message a right-click
// landed in, derive a keyboard-triggered message menu target, and resolve a
// selection inside the Review diff pane to a `Review · <path>` quote draft.
// Pure rules live in `lib/messageQuotes.ts`; this module is the only one that
// reads the DOM and is covered by jsdom tests + Playwright QA.

import {
  normalizeQuoteText,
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
  if (!selection || selection.rangeCount === 0 || selection.isCollapsed) return null;
  const text = normalizeQuoteText(selection.toString());
  if (text.length === 0) return null;
  const anchor = resolveQuoteAnchor(elementForNode(selection.anchorNode));
  const focus = resolveQuoteAnchor(elementForNode(selection.focusNode));
  if (!anchor || !focus) return null;
  if (anchor.container !== focus.container) return null;
  if (anchor.role !== focus.role || anchor.turnId !== focus.turnId) return null;
  let rect: QuoteAnchorRect | null = null;
  try {
    rect = selectionRect(selection.getRangeAt(0));
  } catch {
    rect = null;
  }
  return {
    role: anchor.role,
    text,
    turnId: anchor.turnId,
    messageId: anchor.messageId,
    rect,
  };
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
  if (!pane || !body) return null;
  // A stale range can still point into a diff that a file switch unmounted.
  if (typeof pane.isConnected === 'boolean' && !pane.isConnected) return null;
  if (body.closest(REVIEW_QUOTE_SELECTOR) !== pane) return null;
  return { pane, body, chunk };
}

/** Exact plain text for Copy in a split diff. A range may cross the other
 * column in DOM order even when the pointer stayed on one side. Null means
 * an ordinary selection; empty means the endpoints cannot describe one side.
 * The caller normalizes only for quotes. */
export function splitReviewSelectionText(range: Range): string | null {
  const start = elementForNode(range.startContainer);
  const end = elementForNode(range.endContainer);
  const view = start?.closest('[data-review-layout="split"]');
  if (!view && !end?.closest('[data-review-layout="split"]')) return null;
  const a = start?.closest(REVIEW_TEXT_CHUNK_SELECTOR);
  const b = end?.closest(REVIEW_TEXT_CHUNK_SELECTOR);
  if (!a && !b) return null;
  if (!view || !view.isConnected || !a || !b || !view.contains(b)) return '';
  if (a === b) return a.hasAttribute('data-review-blank') ? '' : range.toString();
  const side = a.getAttribute('data-review-column');
  if ((side !== 'old' && side !== 'new') || b.getAttribute('data-review-column') !== side) return '';
  try {
    const fragment = range.cloneContents();
    const chunks: string[] = [];
    for (const node of fragment.querySelectorAll(REVIEW_TEXT_CHUNK_SELECTOR)) {
      if (node.getAttribute('data-review-column') !== side && !node.matches('.diff-hunk-head')) continue;
      chunks.push(node.hasAttribute('data-review-blank') ? '' : node.textContent ?? '');
    }
    return chunks.join('\n');
  } catch {
    return '';
  }
}

function collectReviewChunks(node: Node, chunks: string[]): void {
  if (node.nodeType !== 1) return;
  const element = node as Element;
  if (element.matches(REVIEW_TEXT_CHUNK_SELECTOR)) {
    chunks.push(element.textContent ?? '');
    return;
  }
  for (const child of Array.from(element.childNodes)) collectReviewChunks(child, chunks);
}

/**
 * Extract the text of a selection inside a Review diff body:
 *  - walks the cloned range and collects only quotable diff chunks (`.diff-text`
 *    per line, `.diff-hunk-head`, `.diff-nonl`, `.diff-raw`), so line numbers and
 *    `+`/`-` gutter signs never leak into the quote;
 *  - joins consecutive diff chunks with a newline;
 *  - falls back to the cloned range's text when the selection lives inside one
 *    text node (a single-line partial selection clones as a bare text node);
 *  - normalizes with the layout-preserving `normalizeQuotePassage`.
 */
export function extractReviewDiffSelectionText(range: Range): string {
  const split = splitReviewSelectionText(range);
  if (split !== null) return normalizeQuotePassage(split);
  let fragment: DocumentFragment;
  try {
    fragment = range.cloneContents();
  } catch {
    return '';
  }
  const chunks: string[] = [];
  for (const child of Array.from(fragment.childNodes)) collectReviewChunks(child, chunks);
  const raw = chunks.length > 0 ? chunks.join('\n') : (fragment.textContent ?? '');
  return normalizeQuotePassage(raw);
}

/**
 * Resolve the current (or supplied) document selection to a Review quote when
 * both endpoints sit in diff text inside the same Review diff pane and file.
 *
 * Refused: collapsed/empty selections, selections outside the Review diff body
 * (transcript, terminal, sidebar, review header/file list, banners), a
 * selection spanning two diff panes, and selections touching an excluded
 * control. `detail` is the selected file path read from the pane's
 * `data-review-path` (missing → plain `Review`).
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
  if (!selection || selection.rangeCount === 0 || selection.isCollapsed) return null;
  const anchor = reviewSelectionAnchorForNode(selection.anchorNode);
  const focus = reviewSelectionAnchorForNode(selection.focusNode);
  if (!anchor || !focus) return null;
  if (anchor.pane !== focus.pane || anchor.body !== focus.body) return null;
  let range: Range;
  let text: string;
  try {
    range = selection.getRangeAt(0);
    text = extractReviewDiffSelectionText(range);
  } catch {
    return null;
  }
  if (text.length === 0) return null;
  const path = anchor.pane.getAttribute('data-review-path') ?? '';
  const draft = reviewQuoteDraft(text, path);
  if (!draft) return null;
  let rect: QuoteAnchorRect | null = null;
  try {
    rect = selectionRect(range);
  } catch {
    rect = null;
  }
  return { ...draft, text, rect };
}
