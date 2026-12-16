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
import { memo, useEffect, useMemo, useRef, useState } from 'react';
import type { MouseEvent as ReactMouseEvent } from 'react';
import {
  Check,
  ChevronRight,
  Code,
  Copy,
  GitFork,
  Minimize2,
  RotateCcw,
  SquareCheckBig,
  TextSelect,
  X,
} from 'lucide-react';
import { copyToClipboard } from '../lib/clipboard';
import { messageMenuSections } from '../lib/contextMenu';
import { composerFallback, findCodeBlockText, selectElementText } from '../lib/fieldEdit';
import { turnAnchorMessageId, turnAssistantAnchorMessageId } from '../lib/messageHistory';
import type { TurnView } from '../lib/ledger';
import { turnCopyText, turnFeed } from '../lib/ledger';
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

function TurnCardImpl({
  turn,
  selectedCallId,
  onSelectTool,
  onForkHere,
  onRewindHere,
}: {
  turn: TurnView;
  selectedCallId: string | null;
  onSelectTool: (callId: string) => void;
  /** T36: fork the conversation through the end of this turn into a new session. */
  onForkHere: (messageId: string) => void;
  /** T36: ask to rewind to the start of this turn (opens the confirm modal). */
  onRewindHere: (messageId: string) => void;
}) {
  const feed = useMemo(() => turnFeed(turn), [turn]);
  const streaming = turn.status === 'streaming';
  const waiting =
    streaming && turn.blocks.length === 0 && turn.tools.length === 0 && turn.notices.length === 0;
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
    const specs = messageMenuSections({
      messageText,
      selectionText,
      codeText,
      hasContent,
      history: { messageId: anchorMessageId },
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
      estimatedHeight: 264,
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
          <div className="turn-bubble">{turn.request.text}</div>
        </div>
      )}

      <div className="turn-response">
        {waiting ? (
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
            <div className="turn-feed">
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
                        <MarkdownView text={item.block.summary} />
                      </div>
                    </details>
                  ) : item.block.id === streamingTailId ? (
                    <StreamingText key={item.block.id} text={item.block.text} />
                  ) : (
                    <MarkdownView key={item.block.id} text={item.block.text} />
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
          <div className="turn-actions">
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
