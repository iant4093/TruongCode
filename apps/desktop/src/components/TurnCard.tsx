// One transcript turn: the user's request bubble followed by the assistant's
// response, collapsed tool summaries, reasoning disclosure, a collapsed
// Markdown compaction disclosure, abnormal stop notices and a quiet Copy icon.
//
// Clean/OpenCode-like chrome: no avatar, assistant name, timestamp, streaming
// label, per-turn usage footer or "Turn complete" banner. Assistant prose starts
// flush with the content column; only the user bubble is visually framed.
//
// Performance: the component is memoized and only the in-progress streaming
// text tail renders as plain text (no marked + DOMPurify per token). Every
// completed block renders through the sanitized MarkdownView exactly once, and
// the final assistant answer is full Markdown as soon as the turn completes.
import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { MouseEvent as ReactMouseEvent } from 'react';
import { createPortal } from 'react-dom';
import {
  Check,
  ChevronRight,
  Code,
  Copy,
  CornerDownRight,
  GitFork,
  ImageOff,
  Minimize2,
  Quote as QuoteIcon,
  RotateCcw,
  SquareCheckBig,
  TextSelect,
  X,
} from 'lucide-react';
import type { ImageAttachmentInput } from '../contract';
import { imageAltText, imageDataUrl } from '../lib/attachments';
import { copyToClipboard } from '../lib/clipboard';
import { estimateContextMenuHeight, messageMenuSections } from '../lib/contextMenu';
import { composerFallback, findCodeBlockText, selectElementText } from '../lib/fieldEdit';
import { turnAnchorMessageId, turnAssistantAnchorMessageId } from '../lib/messageHistory';
import {
  messageQuoteDraft,
  turnAssistantQuoteMessageId,
  turnUserQuoteMessageId,
  type QuoteDraft,
} from '../lib/messageQuotes';
import { quoteMessageZone, resolveQuoteSelection } from '../lib/messageQuotesDom';
import type { TurnView } from '../lib/ledger';
import { turnCopyText, turnFeed } from '../lib/ledger';
import {
  sessionLinkLabel,
  sessionLinkTitle,
  tokenizeSessionMentions,
  type SessionLinkTarget,
} from '../lib/sessionMentions';
import { emitToast } from '../lib/toastBus';
import { showContextMenu, toContextSections, type ContextMenuIcon } from './ContextMenu';
import { MarkdownView } from './MarkdownView';
import { NoticeBanner } from './Notice';
import { ToolTimeline } from './ToolTimeline';

/** How long the Copy action keeps its Copied / Copy failed feedback. */
const COPY_FEEDBACK_MS = 1600;

const MESSAGE_MENU_ICONS: Record<string, ContextMenuIcon> = {
  'copy-message': Copy,
  'copy-selection': TextSelect,
  'copy-code': Code,
  'quote-message': QuoteIcon,
  'quote-selection': QuoteIcon,
  'select-all': SquareCheckBig,
  'fork-message': GitFork,
  'rewind-message': RotateCcw,
};

type CopyState = 'idle' | 'copied' | 'failed';

function ReasoningBlock({ text }: { text: string }) {
  return (
    <details className="reasoning">
      <summary>
        <ChevronRight size={13} className="reasoning-chevron" aria-hidden="true" />
        <span className="reasoning-label">Reasoning</span>
        <span className="reasoning-meta">{text.length.toLocaleString()} characters</span>
      </summary>
      <div className="reasoning-body">{text}</div>
    </details>
  );
}

/**
 * In-progress streaming prose: a cheap plain-text tail with newlines preserved.
 * Once the turn finishes (or another block/tool follows), the block switches to
 * `MarkdownView`, so final answers are always fully rendered Markdown.
 */
function StreamingText({ text }: { text: string }) {
  return <div className="md-streaming">{text}</div>;
}

interface PreviewImage {
  src: string;
  alt: string;
}

/**
 * T44: clickable `@session:<uuid>` chip inside a user bubble. A real button so
 * Tab/Enter/Space work; the label is the known session title or the short-id
 * fallback, and `data-session-raw` keeps the exact source token available for
 * tests/tooltips. The raw message text stays in the turn data for copy/export.
 */
function SessionChip({
  id,
  raw,
  label,
  title,
  onOpen,
}: {
  id: string;
  raw: string;
  label: string;
  title: string;
  onOpen: (sessionId: string) => void;
}) {
  return (
    <button
      type="button"
      className="session-link turn-session-link"
      data-session-id={id}
      data-session-raw={raw}
      title={title}
      aria-label={`Open session: ${label}`}
      onClick={() => onOpen(id)}
    >
      <span className="session-link-label">{label}</span>
    </button>
  );
}

/**
 * User-bubble text: literal text plus session chips for valid `@session:`
 * tokens. Every non-token segment is rendered as React text (unsafe HTML is
 * never interpreted); copy/export read the raw `turn.request.text`.
 */
function UserMessageText({
  text,
  sessionLinks,
  onOpenSessionLink,
}: {
  text: string;
  sessionLinks: ReadonlyMap<string, SessionLinkTarget>;
  onOpenSessionLink: (sessionId: string) => void;
}) {
  const segments = useMemo(() => tokenizeSessionMentions(text), [text]);
  if (segments.every((segment) => segment.kind === 'text')) {
    return <>{text}</>;
  }
  return (
    <>
      {segments.map((segment, index) => {
        if (segment.kind === 'text') {
          return <span key={`text:${index}`}>{segment.text}</span>;
        }
        const target = sessionLinks.get(segment.id);
        const label = sessionLinkLabel(segment.id, target?.title);
        return (
          <SessionChip
            key={`session:${segment.id}:${index}`}
            id={segment.id}
            raw={segment.raw}
            label={label}
            title={sessionLinkTitle(segment.id, target)}
            onOpen={onOpenSessionLink}
          />
        );
      })}
    </>
  );
}

/**
 * One user image attachment in the transcript: a constrained thumbnail button
 * that opens the lightbox. `loading` shows a quiet shimmer until the data URL
 * decodes; `error` swaps in an icon + filename fallback so a corrupt payload
 * never leaves a broken-image glyph.
 */
function AttachmentThumb({
  image,
  onOpen,
}: {
  image: ImageAttachmentInput;
  onOpen: (preview: PreviewImage, trigger: HTMLElement) => void;
}) {
  const [state, setState] = useState<'loading' | 'loaded' | 'error'>('loading');
  const alt = imageAltText(image.name);
  if (state === 'error') {
    return (
      <span
        className="turn-attachment turn-attachment-fallback"
        role="img"
        aria-label={`${alt} — preview unavailable`}
        title={alt}
      >
        <ImageOff size={16} aria-hidden="true" />
        <span className="turn-attachment-fallback-name">{alt}</span>
      </span>
    );
  }
  const src = imageDataUrl(image.media_type, image.data);
  return (
    <button
      type="button"
      className={`turn-attachment${state === 'loading' ? ' is-loading' : ''}${
        state === 'loaded' ? ' is-loaded' : ''
      }`}
      aria-label={`Preview image: ${alt}`}
      title={`${alt} — click to preview`}
      data-testid="turn-attachment"
      onClick={(event) => onOpen({ src, alt }, event.currentTarget)}
    >
      <img
        className="turn-attachment-image"
        src={src}
        alt={alt}
        draggable={false}
        onLoad={() => setState('loaded')}
        onError={() => setState('error')}
      />
      {state === 'loading' && <span className="turn-attachment-loading" aria-hidden="true" />}
    </button>
  );
}

/**
 * Simple full-image lightbox: backdrop click, the X button and Esc close it;
 * focus moves to the close button on open and returns to the thumbnail that
 * opened it on close. Only the close button is tabbable (Tab is trapped there),
 * so keyboard focus cannot wander behind the overlay.
 */
function ImageLightbox({
  preview,
  onClose,
}: {
  preview: PreviewImage;
  onClose: () => void;
}) {
  const closeRef = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    closeRef.current?.focus();
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        onClose();
        return;
      }
      if (event.key === 'Tab') {
        event.preventDefault();
        closeRef.current?.focus();
      }
    };
    document.addEventListener('keydown', onKeyDown, true);
    return () => document.removeEventListener('keydown', onKeyDown, true);
  }, [onClose]);

  return createPortal(
    <div
      className="image-lightbox-backdrop"
      data-testid="image-lightbox-backdrop"
      onClick={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div
        className="image-lightbox"
        role="dialog"
        aria-modal="true"
        aria-label={`Image preview: ${preview.alt}`}
        data-testid="image-lightbox"
      >
        <button
          ref={closeRef}
          type="button"
          className="image-lightbox-close"
          aria-label="Close image preview"
          title="Close (Esc)"
          onClick={onClose}
        >
          <X size={16} strokeWidth={2} aria-hidden="true" />
        </button>
        <img
          className="image-lightbox-image"
          src={preview.src}
          alt={preview.alt}
          draggable={false}
        />
        <div className="image-lightbox-caption">{preview.alt}</div>
      </div>
    </div>,
    document.body,
  );
}

function TurnCardImpl({
  turn,
  selectedCallId,
  onSelectTool,
  onForkHere,
  onRewindHere,
  sessionLinks,
  onOpenSessionLink,
  onQuote,
  sendingImage = false,
}: {
  turn: TurnView;
  selectedCallId: string | null;
  onSelectTool: (callId: string) => void;
  /** T36: fork the conversation through the end of this turn into a new session. */
  onForkHere: (messageId: string) => void;
  /** T36: ask to rewind to the start of this turn (opens the confirm modal). */
  onRewindHere: (messageId: string) => void;
  /** T44: known session titles/workspaces for `@session:` chip labels. */
  sessionLinks: ReadonlyMap<string, SessionLinkTarget>;
  /** T44: open a session from a chip (stable; App switches cross-workspace). */
  onOpenSessionLink: (sessionId: string) => void;
  /** T46: add a selected passage or whole message to the composer's quote cards. */
  onQuote: (draft: QuoteDraft) => void;
  /**
   * T63: this turn's `send_prompt` request (carrying image attachments) is
   * still in flight. While the optimistic bubble is already on screen, show
   * `Sending image…` instead of `Waiting for the first token…` so the host/IPC
   * + validation phase is not mistaken for a stuck provider.
   */
  sendingImage?: boolean;
}) {
  const feed = useMemo(() => turnFeed(turn), [turn]);
  // T46 source anchors recorded with a quote: the request message for user
  // quotes, the last visible assistant message for assistant quotes (never the
  // user request id — see turnAssistantQuoteMessageId).
  const userQuoteMessageId = turnUserQuoteMessageId(turn);
  const assistantQuoteMessageId = turnAssistantQuoteMessageId(turn);
  const streaming = turn.status === 'streaming';
  // T55: an accepted steer that has not been injected at a step boundary yet.
  // It shows a quiet "applies at the next step" note instead of the normal
  // waiting-for-token / empty-response placeholders.
  const steeringPending =
    streaming && turn.steerPending === true && turn.blocks.length === 0 && turn.tools.length === 0;
  const waiting =
    streaming &&
    !steeringPending &&
    turn.blocks.length === 0 &&
    turn.tools.length === 0 &&
    turn.notices.length === 0;
  // T63: only an in-flight send that actually carries images uses the
  // `Sending image…` wording; text-only sends keep `Waiting for the first token…`.
  const sendingImages = sendingImage && (turn.request?.images?.length ?? 0) > 0;
  // Only the trailing text block of a still-streaming turn is in progress;
  // earlier text blocks (before a tool/compaction/another message) are final
  // and keep their MarkdownView while the turn streams on.
  const lastFeedItem = feed[feed.length - 1];
  const streamingTailId =
    streaming && lastFeedItem?.kind === 'block' && lastFeedItem.block.kind === 'text'
      ? lastFeedItem.block.id
      : null;
  // Response-level copy: assistant prose only (reasoning, compaction summaries
  // and tool output stay out). No text → the action is not rendered.
  const copyText = useMemo(() => turnCopyText(turn), [turn]);
  const canCopy = copyText.length > 0;
  const [copyState, setCopyState] = useState<CopyState>('idle');
  const copyTimer = useRef<number | null>(null);
  // T34: lightbox state lives per card; only one card's preview can be open and
  // focus returns to the thumbnail that opened it.
  const [preview, setPreview] = useState<PreviewImage | null>(null);
  const previewTriggerRef = useRef<HTMLElement | null>(null);
  const openPreview = useCallback((next: PreviewImage, trigger: HTMLElement) => {
    previewTriggerRef.current = trigger;
    setPreview(next);
  }, []);
  const closePreview = useCallback(() => {
    setPreview(null);
    const trigger = previewTriggerRef.current;
    previewTriggerRef.current = null;
    if (trigger && trigger.isConnected) {
      trigger.focus();
    } else {
      composerFallback()?.focus();
    }
  }, []);

  useEffect(
    () => () => {
      if (copyTimer.current !== null) {
        window.clearTimeout(copyTimer.current);
      }
    },
    [],
  );

  async function handleCopy() {
    const ok = await copyToClipboard(copyText);
    setCopyState(ok ? 'copied' : 'failed');
    if (copyTimer.current !== null) {
      window.clearTimeout(copyTimer.current);
    }
    copyTimer.current = window.setTimeout(() => {
      copyTimer.current = null;
      setCopyState('idle');
    }, COPY_FEEDBACK_MS);
  }

  // T27: right-click on the user bubble or assistant response opens a compact
  // copy menu for this message (Copy message / Copy selection / Copy code /
  // Select all). Buttons, links and inputs keep their own handling: the
  // document fallback shows link/edit/generic menus for those targets.
  function handleTurnContextMenu(event: ReactMouseEvent<HTMLElement>) {
    const target = event.target instanceof Element ? event.target : null;
    if (!target) return;
    if (
      target.closest('button, a[href], input, textarea, select, [contenteditable="true"]')
    ) {
      return;
    }
    const isRequest = Boolean(target.closest('.turn-request-row'));
    const messageText = isRequest ? (turn.request?.text ?? '') : copyText;
    const selectionText = window.getSelection()?.toString() ?? '';
    const codeText = findCodeBlockText(target);
    const hasContent = (event.currentTarget.textContent ?? '').trim().length > 0;
    // T36: the history anchor is the selected message itself. The backend
    // resolves either the user request or an assistant row to the same turn
    // boundary (the whole turn), so Fork from here / Rewind to here… agree no
    // matter which bubble was right-clicked. Unsaved optimistic turns have no
    // anchor and keep the entries disabled.
    const anchorMessageId = isRequest
      ? turnAnchorMessageId(turn)
      : turnAssistantAnchorMessageId(turn);
    // T46: Quote message only for a real user request or assistant prose
    // (tool output, reasoning and compaction only allow selection quotes).
    // Quote selection only when the live selection resolves to one message;
    // the draft carries that message's role/turn/message anchor, not the
    // right-clicked one, so a selection quoted from another turn is labelled
    // honestly.
    const quoteZone = quoteMessageZone(target);
    const messageQuote =
      quoteZone === 'none'
        ? null
        : messageQuoteDraft(turn, quoteZone, quoteZone === 'user' ? messageText : copyText);
    const selectedQuote = resolveQuoteSelection(window.getSelection());
    const selectionQuote: QuoteDraft | null =
      selectedQuote === null
        ? null
        : {
            role: selectedQuote.role,
            text: selectedQuote.text,
            turnId: selectedQuote.turnId,
            messageId: selectedQuote.messageId,
          };
    const specs = messageMenuSections({
      messageText,
      selectionText,
      codeText,
      hasContent,
      history: { messageId: anchorMessageId },
      quote: {
        messageText: messageQuote?.text ?? '',
        selectionText: selectionQuote?.text ?? '',
      },
    });
    if (specs.length === 0) return;
    event.preventDefault();
    event.stopPropagation();
    const copyWithToast = async (text: string, success: string, failure: string) => {
      const ok = await copyToClipboard(text);
      emitToast(ok ? 'success' : 'error', ok ? success : failure);
    };
    const sections = toContextSections(specs, MESSAGE_MENU_ICONS, {
      'copy-message': {
        restoreFocusOnSelect: true,
        onSelect: () => copyWithToast(messageText, 'Message copied.', 'Could not copy the message.'),
      },
      'copy-selection': {
        restoreFocusOnSelect: true,
        onSelect: () =>
          copyWithToast(selectionText, 'Selection copied.', 'Could not copy the selection.'),
      },
      'copy-code': {
        restoreFocusOnSelect: true,
        onSelect: () => copyWithToast(codeText, 'Code copied.', 'Could not copy the code.'),
      },
      'quote-message': {
        restoreFocusOnSelect: true,
        onSelect: () => {
          if (messageQuote !== null) onQuote(messageQuote);
        },
      },
      'quote-selection': {
        restoreFocusOnSelect: true,
        onSelect: () => {
          if (selectionQuote !== null) onQuote(selectionQuote);
        },
      },
      'select-all': {
        onSelect: () => {
          const scope =
            (isRequest ? target.closest('.turn-bubble') : target.closest('.turn-feed')) ??
            event.currentTarget;
          selectElementText(scope);
        },
      },
      'fork-message': {
        onSelect: () => {
          if (anchorMessageId !== null) onForkHere(anchorMessageId);
        },
      },
      'rewind-message': {
        onSelect: () => {
          if (anchorMessageId !== null) onRewindHere(anchorMessageId);
        },
      },
    });
    showContextMenu({
      x: Math.round(event.clientX),
      y: Math.round(event.clientY),
      label: isRequest ? 'User message actions' : 'Assistant message actions',
      menuId: 'message-context-menu',
      testId: 'context-menu-message',
      width: 244,
      estimatedHeight: estimateContextMenuHeight(specs),
      anchor: event.currentTarget,
      fallbackFocus: composerFallback(),
      sections,
    });
  }

  const copyLabel =
    copyState === 'copied'
      ? 'Response copied to clipboard'
      : copyState === 'failed'
        ? 'Copy failed — try again'
        : 'Copy response';
  const copyTitle =
    copyState === 'copied' ? 'Copied' : copyState === 'failed' ? 'Copy failed' : 'Copy response';

  return (
    <article
      className={`turn${streaming ? ' is-streaming' : ''}`}
      data-turn-id={turn.id}
      onContextMenu={handleTurnContextMenu}
    >
      {turn.request && (
        <div className="turn-request-row">
          <div
            className={`turn-bubble${
              (turn.request.images ?? []).length > 0 ? ' has-images' : ''
            }${turn.request.text.length === 0 ? ' is-image-only' : ''}`}
            data-quote-role="user"
            data-quote-message-id={userQuoteMessageId ?? undefined}
          >
            {turn.request.steered && (
              <span
                className="turn-steered-tag"
                data-testid="steer-tag"
                title="Steered into the running turn at the next step boundary"
              >
                <CornerDownRight size={11} strokeWidth={2} aria-hidden="true" />
                Steered
              </span>
            )}
            {(turn.request.images ?? []).length > 0 && (
              <div
                className="turn-attachments"
                role="group"
                aria-label={`Attached images (${(turn.request.images ?? []).length})`}
              >
                {(turn.request.images ?? []).map((image, index) => (
                  <AttachmentThumb
                    key={`${index}:${image.name ?? ''}:${image.data.slice(0, 16)}`}
                    image={image}
                    onOpen={openPreview}
                  />
                ))}
              </div>
            )}
            {turn.request.text.length > 0 && (
              <div className="turn-bubble-text">
                <UserMessageText
                  text={turn.request.text}
                  sessionLinks={sessionLinks}
                  onOpenSessionLink={onOpenSessionLink}
                />
              </div>
            )}
          </div>
        </div>
      )}
      {preview !== null && <ImageLightbox preview={preview} onClose={closePreview} />}

      <div className="turn-response">
        {steeringPending ? (
          <div className="steer-pending-row" role="status" data-testid="steer-pending">
            <CornerDownRight size={12} strokeWidth={1.8} aria-hidden="true" />
            <span>Applies at the next step…</span>
          </div>
        ) : waiting && sendingImages ? (
          <div className="thinking-row image-sending-row" role="status" data-testid="image-sending">
            <span className="thinking-dots" aria-hidden="true">
              <span />
              <span />
              <span />
            </span>
            <span className="muted">Sending image…</span>
          </div>
        ) : waiting ? (
          <div className="thinking-row" role="status">
            <span className="thinking-dots" aria-hidden="true">
              <span />
              <span />
              <span />
            </span>
            <span className="muted">Waiting for the first token…</span>
          </div>
        ) : (
          <>
            {turn.blocks.length === 0 && turn.tools.length === 0 && (
              <p className="muted turn-empty">No response content was recorded for this turn.</p>
            )}
            <div
              className="turn-feed"
              data-quote-role="assistant"
              data-quote-message-id={assistantQuoteMessageId ?? undefined}
            >
              {feed.map((item, itemIndex) =>
                item.kind === 'block' ? (
                  item.block.kind === 'reasoning' ? (
                    <ReasoningBlock key={item.block.id} text={item.block.text} />
                  ) : item.block.kind === 'compaction' ? (
                    <details className="compaction-block" key={item.block.id}>
                      <summary className="compaction-summary-row">
                        <Minimize2 size={13} className="compaction-icon" aria-hidden="true" />
                        <span className="compaction-label">Context compacted</span>
                        <span className="compaction-hint compaction-hint-closed">
                          View summary
                        </span>
                        <span className="compaction-hint compaction-hint-open">
                          Hide summary
                        </span>
                        <ChevronRight
                          size={13}
                          className="compaction-chevron"
                          aria-hidden="true"
                        />
                      </summary>
                      <div className="compaction-body">
                        <MarkdownView
                          text={item.block.summary}
                          sessionLinks={sessionLinks}
                          onOpenSessionLink={onOpenSessionLink}
                        />
                      </div>
                    </details>
                  ) : item.block.id === streamingTailId ? (
                    <StreamingText key={item.block.id} text={item.block.text} />
                  ) : (
                    <MarkdownView
                      key={item.block.id}
                      text={item.block.text}
                      sessionLinks={sessionLinks}
                      onOpenSessionLink={onOpenSessionLink}
                    />
                  )
                ) : (
                  <ToolTimeline
                    key={`tools-${item.tools[0]?.callId ?? itemIndex}`}
                    tools={item.tools}
                    selectedCallId={selectedCallId}
                    onSelectTool={onSelectTool}
                  />
                ),
              )}
            </div>
          </>
        )}

        {turn.notices.length > 0 && (
          <div className="turn-notices" aria-label="Turn notices">
            {turn.notices.map((notice) => (
              <NoticeBanner
                key={notice.id}
                kind={notice.kind}
                text={notice.text}
                className="turn-notice"
              />
            ))}
          </div>
        )}

        {canCopy && (
          <div className="turn-actions" data-quote-ignore="true">
            <button
              type="button"
              className={`icon-button turn-copy-button${copyState === 'copied' ? ' is-copied' : ''}${
                copyState === 'failed' ? ' is-failed' : ''
              }`}
              onClick={() => void handleCopy()}
              aria-label={copyLabel}
              title={copyTitle}
            >
              {copyState === 'copied' ? (
                <Check size={14} aria-hidden="true" />
              ) : copyState === 'failed' ? (
                <X size={14} aria-hidden="true" />
              ) : (
                <Copy size={14} aria-hidden="true" />
              )}
            </button>
            <span className="sr-only" role="status" aria-live="polite">
              {copyState === 'copied'
                ? 'Response copied to clipboard'
                : copyState === 'failed'
                  ? 'Copy failed'
                  : ''}
            </span>
          </div>
        )}
      </div>
    </article>
  );
}

/** Memoized: completed turns keep their identity across streaming deltas. */
export const TurnCard = memo(TurnCardImpl);
TurnCard.displayName = 'TurnCard';
