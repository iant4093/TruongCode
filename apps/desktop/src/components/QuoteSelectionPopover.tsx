// T46: floating "Quote" button shown near a live transcript text selection.
// T49: the same button also appears for a selection inside the Review diff
// pane (resolved by `resolveReviewQuoteSelection` → `Review · <path>`).
//
// The popover is a portal at document.body with fixed viewport-clamped
// placement (`lib/messageQuotes.placeQuoteButton`). It is a pointer shortcut
// only: the primary keyboard path is the message context menu
// (Shift+F10 / ContextMenu key → Quote selection) for the transcript and the
// Review header `Quote selection` action for diffs. Requirements honoured here:
//  - show only when the selection resolves to one transcript message role or
//    one Review diff file (`resolveQuoteSelection` rejects inputs, buttons,
//    menus, cross-message; `resolveReviewQuoteSelection` rejects non-diff
//    chrome and cross-pane selections);
//  - never steal the selection on click (`mousedown` preventDefault + capture
//    at show time, then verify a Review range is still live on activation);
//  - hide on collapse, scroll, resize, Escape and when a context menu opens;
//  - hidden entirely when the workbench is not active or a modal is open.
import { useCallback, useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { MessageSquarePlus, Quote as QuoteIcon } from 'lucide-react';
import {
  QUOTE_COPY,
  normalizeQuoteText,
  placeQuoteButton,
  type QuoteDraft,
} from '../lib/messageQuotes';
import {
  canCommentOnSelection,
  commentOnSelection,
  resolveQuoteSelection,
  resolveReviewQuoteSelection,
  sameReviewActions,
  sameReviewSelection,
  type ReviewSelectionQuote,
  type SelectionQuote,
} from '../lib/messageQuotesDom';
import { getContextMenuRequest, useActiveContextMenu } from './ContextMenu';

type CapturedQuote = SelectionQuote | ReviewSelectionQuote;

interface QuoteButtonState {
  quote: CapturedQuote;
  left: number;
  top: number;
}

function samePlacement(
  current: QuoteButtonState | null,
  next: QuoteButtonState,
): boolean {
  return (
    current !== null &&
    current.left === next.left &&
    current.top === next.top &&
    current.quote.role === next.quote.role &&
    (next.quote.role !== 'review' || sameReviewActions(current.quote, next.quote)) &&
    current.quote.text === next.quote.text &&
    current.quote.turnId === next.quote.turnId &&
    current.quote.messageId === next.quote.messageId &&
    (current.quote.detail ?? '') === (next.quote.detail ?? '')
  );
}

export function QuoteSelectionPopover({
  onQuote,
  enabled = true,
}: {
  /** Add a captured selection to the composer (App clears the selection). */
  onQuote: (draft: QuoteDraft) => void;
  /** True only while the ready workbench is visible and no modal is open. */
  enabled?: boolean;
}) {
  const [button, setButton] = useState<QuoteButtonState | null>(null);
  const buttonRef = useRef<HTMLButtonElement>(null);
  const pointerDownRef = useRef(false);
  const suppressedRef = useRef<string | null>(null);
  const menuOpen = useActiveContextMenu() !== null;

  const recompute = useCallback(() => {
    if (!enabled || getContextMenuRequest() !== null) {
      setButton(null);
      return;
    }
    const quote = resolveQuoteSelection() ?? resolveReviewQuoteSelection();
    if (quote === null || quote.rect === null) {
      suppressedRef.current = null;
      setButton(null);
      return;
    }
    if (suppressedRef.current !== null) {
      const raw = typeof window !== 'undefined' ? (window.getSelection()?.toString() ?? '') : '';
      if (normalizeQuoteText(raw) === suppressedRef.current) {
        setButton(null);
        return;
      }
      suppressedRef.current = null;
    }
    const placed = placeQuoteButton(quote.rect, {
      width: typeof window !== 'undefined' ? window.innerWidth : 0,
      height: typeof window !== 'undefined' ? window.innerHeight : 0,
    }, canCommentOnSelection(quote) ? { width: 192 } : undefined);
    const next: QuoteButtonState = { quote, left: placed.left, top: placed.top };
    setButton((current) => (samePlacement(current, next) ? current : next));
  }, [enabled]);

  // Context menu opens: hide the button (the menu may be about the selection).
  // When the menu closes, recompute so a selection that still exists can be
  // quoted from the button again.
  useEffect(() => {
    if (menuOpen) {
      setButton(null);
      return;
    }
    recompute();
  }, [menuOpen, recompute]);

  useEffect(() => {
    if (!enabled) {
      setButton(null);
      return undefined;
    }
    const targetInsidePopover = (target: EventTarget | null): boolean =>
      target instanceof Element && Boolean(target.closest('.quote-selection-popover'));
    const onSelectionChange = () => {
      if (pointerDownRef.current) return;
      recompute();
    };
    const onPointerDown = (event: PointerEvent) => {
      if (targetInsidePopover(event.target)) return;
      pointerDownRef.current = true;
      setButton(null);
    };
    const onPointerUp = () => {
      if (pointerDownRef.current) {
        pointerDownRef.current = false;
      }
      // A tick so the browser has committed the selection from this gesture.
      window.setTimeout(recompute, 0);
    };
    const onKeyUp = () => {
      if (!pointerDownRef.current) recompute();
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || buttonRef.current === null) return;
      // Hide only; don't preventDefault so App's existing Esc handling (stop
      // turn, close overlays) is unchanged. Suppress until the selection
      // changes so the same passage doesn't immediately re-open the button.
      suppressedRef.current = normalizeQuoteText(window.getSelection()?.toString() ?? '');
      setButton(null);
    };
    const onScroll = () => setButton(null);
    const onResize = () => setButton(null);
    const onContextMenu = () => setButton(null);
    const onBlur = () => {
      pointerDownRef.current = false;
      setButton(null);
    };
    document.addEventListener('selectionchange', onSelectionChange);
    document.addEventListener('pointerdown', onPointerDown, true);
    window.addEventListener('pointerup', onPointerUp, true);
    document.addEventListener('mouseup', onPointerUp, true);
    document.addEventListener('keyup', onKeyUp, true);
    document.addEventListener('keydown', onKeyDown, true);
    document.addEventListener('scroll', onScroll, true);
    window.addEventListener('resize', onResize);
    document.addEventListener('contextmenu', onContextMenu, true);
    window.addEventListener('blur', onBlur);
    return () => {
      document.removeEventListener('selectionchange', onSelectionChange);
      document.removeEventListener('pointerdown', onPointerDown, true);
      window.removeEventListener('pointerup', onPointerUp, true);
      document.removeEventListener('mouseup', onPointerUp, true);
      document.removeEventListener('keyup', onKeyUp, true);
      document.removeEventListener('keydown', onKeyDown, true);
      document.removeEventListener('scroll', onScroll, true);
      window.removeEventListener('resize', onResize);
      document.removeEventListener('contextmenu', onContextMenu, true);
      window.removeEventListener('blur', onBlur);
    };
  }, [enabled, recompute]);

  if (!enabled || menuOpen || button === null) return null;

  const captured = button.quote;
  const comment = canCommentOnSelection(captured);
  const fromTranscript = captured.role === 'user' || captured.role === 'assistant';
  return createPortal(
    <div
      className="quote-selection-popover"
      data-testid="quote-selection-popover"
      data-quote-source={captured.role}
      role={comment ? 'group' : undefined}
      aria-label={comment ? 'Selected diff text' : undefined}
      style={{ left: button.left, top: button.top }}
    >
      <button
        ref={buttonRef}
        type="button"
        className="quote-selection-button"
        data-testid="quote-selection-button"
        aria-label={QUOTE_COPY.quoteSelection}
        aria-keyshortcuts={fromTranscript ? 'Shift+F10' : undefined}
        title={
          fromTranscript
            ? 'Quote selection into chat (or Shift+F10 for the message menu)'
            : 'Quote selection into chat'
        }
        onMouseDown={(event) => {
          // Keep the current selection and focus while clicking the button.
          event.preventDefault();
        }}
        onClick={(event) => {
          event.preventDefault();
          event.stopPropagation();
          setButton(null);
          if (captured.role === 'review') {
            const current = resolveReviewQuoteSelection();
            if (!current || !sameReviewSelection(captured, current)) return;
          }
          onQuote({
            role: captured.role,
            text: captured.text,
            turnId: captured.turnId,
            messageId: captured.messageId,
            ...(captured.detail !== undefined ? { detail: captured.detail } : null),
          });
        }}
      >
        <QuoteIcon size={13} strokeWidth={1.9} aria-hidden="true" />
        <span>{QUOTE_COPY.action}</span>
      </button>
      {comment && (
        <button
          type="button"
          className="quote-selection-button"
          aria-label="Comment on selected lines"
          title="Add a local comment on these lines"
          onMouseDown={event => event.preventDefault()}
          onClick={event => {
            event.preventDefault();
            event.stopPropagation();
            setButton(null);
            commentOnSelection(captured);
          }}
        >
          <MessageSquarePlus size={13} strokeWidth={1.9} aria-hidden="true" />
          <span>Comment</span>
        </button>
      )}
    </div>,
    document.body,
  );
}
