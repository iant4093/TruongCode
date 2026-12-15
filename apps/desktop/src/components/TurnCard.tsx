// One transcript turn: the user's request bubble followed by the assistant's
// response, tool strips, reasoning disclosure, a collapsed Markdown compaction
// disclosure, response-level Copy, stop notices and usage. Mirrors the
// TruongPhoto/TruongPaper chat layout conventions.
//
// Performance: the component is memoized and only the in-progress streaming
// text tail renders as plain text (no marked + DOMPurify per token). Every
// completed block renders through the sanitized MarkdownView exactly once, and
// the final assistant answer is full Markdown as soon as the turn completes.
import { memo, useEffect, useMemo, useRef, useState } from 'react';
import { Check, ChevronRight, Copy, Minimize2, X } from 'lucide-react';
import { copyToClipboard } from '../lib/clipboard';
import type { TurnView } from '../lib/ledger';
import { turnCopyText, turnFeed } from '../lib/ledger';
import { formatClock, formatCost, formatTokens, pluralize } from '../lib/format';
import { MarkdownView } from './MarkdownView';
import { NoticeBanner } from './Notice';
import { ToolTimeline } from './ToolTimeline';

/** How long the Copy action keeps its Copied / Copy failed feedback. */
const COPY_FEEDBACK_MS = 1600;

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
}: {
  turn: TurnView;
  selectedCallId: string | null;
  onSelectTool: (callId: string) => void;
}) {
  const feed = useMemo(() => turnFeed(turn), [turn]);
  const streaming = turn.status === 'streaming';
  const waiting =
    streaming && turn.blocks.length === 0 && turn.tools.length === 0 && turn.notices.length === 0;
  const requestTime = formatClock(turn.request?.createdAt);
  const hasUsage =
    turn.steps > 0 ||
    turn.usage.inputTokens > 0 ||
    turn.usage.outputTokens > 0 ||
    turn.usage.costUsd > 0;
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

  const copyLabel =
    copyState === 'copied'
      ? 'Response copied to clipboard'
      : copyState === 'failed'
        ? 'Copy failed — try again'
        : 'Copy response';
  const copyButtonText =
    copyState === 'copied' ? 'Copied' : copyState === 'failed' ? 'Copy failed' : 'Copy';
  const copyTitle =
    copyState === 'copied' ? 'Copied' : copyState === 'failed' ? 'Copy failed' : 'Copy response';

  return (
    <article className={`turn${streaming ? ' is-streaming' : ''}`} data-turn-id={turn.id}>
      {turn.request && (
        <div className="turn-request-row">
          <div className="turn-bubble">{turn.request.text}</div>
        </div>
      )}

      <div className="turn-assistant-row">
        <div className="assistant-avatar" aria-hidden="true">
          <img src="/app-icon.png" width={18} height={18} alt="" />
        </div>
        <div className="turn-response">
          <div className="turn-response-head">
            <span className="assistant-name">TruongCode</span>
            {requestTime && (
              <time
                className="turn-time"
                dateTime={new Date(turn.request?.createdAt ?? 0).toISOString()}
              >
                {requestTime}
              </time>
            )}
            {streaming && !waiting && (
              <span className="streaming-state">
                <span className="pulse-dot" aria-hidden="true" />
                Streaming
              </span>
            )}
          </div>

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

          {hasUsage && (
            <footer className="turn-foot">
              <span>{pluralize(turn.steps, 'step')}</span>
              <span className="foot-sep" aria-hidden="true">
                ·
              </span>
              <span title="Input and output tokens">
                ↑ {formatTokens(turn.usage.inputTokens)} ↓ {formatTokens(turn.usage.outputTokens)}{' '}
                tokens
              </span>
              <span className="foot-sep" aria-hidden="true">
                ·
              </span>
              <span title="Reported USD cost">{formatCost(turn.usage.costUsd)}</span>
              {turn.usage.cacheReadTokens > 0 && (
                <>
                  <span className="foot-sep" aria-hidden="true">
                    ·
                  </span>
                  <span title="Cache-read input tokens">
                    cache {formatTokens(turn.usage.cacheReadTokens)}
                  </span>
                </>
              )}
            </footer>
          )}

          {canCopy && (
            <div className="turn-copy-row">
              <button
                type="button"
                className={`turn-copy-button${copyState === 'copied' ? ' is-copied' : ''}${
                  copyState === 'failed' ? ' is-failed' : ''
                }`}
                onClick={() => void handleCopy()}
                aria-label={copyLabel}
                title={copyTitle}
              >
                {copyState === 'copied' ? (
                  <Check size={13} aria-hidden="true" />
                ) : copyState === 'failed' ? (
                  <X size={13} aria-hidden="true" />
                ) : (
                  <Copy size={13} aria-hidden="true" />
                )}
                <span>{copyButtonText}</span>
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
      </div>
    </article>
  );
}

/** Memoized: completed turns keep their identity across streaming deltas. */
export const TurnCard = memo(TurnCardImpl);
TurnCard.displayName = 'TurnCard';
