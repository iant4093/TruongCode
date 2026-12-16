// T46 DOM helpers for transcript quoting: resolve a live selection inside a
// turn to a quote draft (role + turn/message id + text), decide which part of a
// message a right-click landed in, and derive a keyboard-triggered message
// menu target. Pure rules live in `lib/messageQuotes.ts`; this module is the
// only one that reads the DOM and is covered by jsdom tests + Playwright QA.

import {
  normalizeQuoteText,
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
