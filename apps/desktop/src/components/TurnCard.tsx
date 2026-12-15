// One transcript turn: the user's request bubble followed by the assistant's
// response, tool strips, reasoning disclosure, compaction note, stop notices
// and usage. Mirrors the TruongPhoto/TruongPaper chat layout conventions.
import { useMemo } from 'react';
import { ChevronRight, Minimize2 } from 'lucide-react';
import type { TurnView } from '../lib/ledger';
import { turnFeed } from '../lib/ledger';
import { formatClock, formatCost, formatTokens, pluralize } from '../lib/format';
import { MarkdownView } from './MarkdownView';
import { NoticeBanner } from './Notice';
import { ToolTimeline } from './ToolTimeline';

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

export function TurnCard({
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
                      <div className="compaction-block" role="note" key={item.block.id}>
                        <div className="compaction-head">
                          <Minimize2 size={13} aria-hidden="true" />
                          <span>Context compacted</span>
                        </div>
                        <p className="compaction-summary">{item.block.summary}</p>
                      </div>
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
        </div>
      </div>
    </article>
  );
}
