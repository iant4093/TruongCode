<script lang="ts">
  import type { TurnView } from '../lib/ledger';
  import { turnFeed } from '../lib/ledger';
  import { formatClock, formatCost, formatTokens, pluralize } from '../lib/format';
  import MarkdownView from './MarkdownView.svelte';
  import ToolTimeline from './ToolTimeline.svelte';

  let {
    turn,
    index,
    selectedCallId,
    onSelectTool,
  }: {
    turn: TurnView;
    index: number;
    selectedCallId: string | null;
    onSelectTool: (callId: string) => void;
  } = $props();

  const feed = $derived(turnFeed(turn));
  const turnNumber = $derived(String(index + 1).padStart(2, '0'));
  const streaming = $derived(turn.status === 'streaming');
  const waiting = $derived(
    streaming && turn.blocks.length === 0 && turn.tools.length === 0 && turn.notices.length === 0,
  );
  const requestTime = $derived(formatClock(turn.request?.createdAt));
  const hasUsage = $derived(
    turn.steps > 0 ||
      turn.usage.inputTokens > 0 ||
      turn.usage.outputTokens > 0 ||
      turn.usage.costUsd > 0,
  );

  function noticeGlyph(kind: string): string {
    switch (kind) {
      case 'success':
        return '✓';
      case 'warning':
        return '▲';
      case 'error':
        return '✕';
      default:
        return '•';
    }
  }
</script>

<article class="turn" class:streaming data-turn-id={turn.id}>
  <header class="turn-head">
    <span class="turn-no">TURN {turnNumber}</span>
    <span class="turn-rule" aria-hidden="true"></span>
    {#if turn.request?.createdAt}
      <time class="turn-time" datetime={new Date(turn.request.createdAt).toISOString()}>
        {requestTime}
      </time>
    {/if}
  </header>

  {#if turn.request}
    <section class="request-card" aria-label={`Request, turn ${turnNumber}`}>
      <div class="request-tag">
        <span class="tri" aria-hidden="true">▲</span>
        <span>REQUEST</span>
      </div>
      <p class="request-text">{turn.request.text}</p>
    </section>
  {/if}

  <section class="response-card" aria-label={`Response, turn ${turnNumber}`}>
    <div class="response-head">
      <span class="response-tag">
        <span class="resp-dot" class:live={streaming} aria-hidden="true"></span>
        <span>RESPONSE</span>
      </span>
      {#if waiting}
        <span class="response-state">
          <span class="typing" aria-hidden="true"><i></i><i></i><i></i></span>
          Waiting for the first token…
        </span>
      {:else if streaming}
        <span class="response-state">Streaming…</span>
      {/if}
    </div>

    {#if !waiting && turn.blocks.length === 0 && turn.tools.length === 0}
      <p class="response-empty">No response content was recorded for this turn.</p>
    {/if}

    <div class="feed">
      {#each feed as item, itemIndex (itemIndex)}
        {#if item.kind === 'block'}
          {#if item.block.kind === 'reasoning'}
            <details class="reasoning">
              <summary>
                <span class="chev" aria-hidden="true">▸</span>
                <span class="reason-label">Reasoning</span>
                <span class="reason-meta">{item.block.text.length.toLocaleString()} chars</span>
              </summary>
              <div class="reasoning-body">{item.block.text}</div>
            </details>
          {:else if item.block.kind === 'compaction'}
            <div class="compaction" role="note">
              <div class="compaction-head">
                <span class="compaction-glyph" aria-hidden="true">◇</span>
                <span class="eyebrow">Context compacted</span>
                <span class="compaction-rule" aria-hidden="true"></span>
              </div>
              <p class="compaction-summary">{item.block.summary}</p>
            </div>
          {:else}
            <div class="block-text">
              <MarkdownView text={item.block.text} />
            </div>
          {/if}
        {:else}
          <ToolTimeline tools={item.tools} {selectedCallId} {onSelectTool} />
        {/if}
      {/each}
    </div>

    {#if waiting}
      <div class="waiting-bars" aria-hidden="true">
        <span></span>
        <span></span>
        <span></span>
      </div>
    {/if}

    {#if turn.notices.length > 0}
      <ul class="turn-notices" aria-label="Turn notices">
        {#each turn.notices as notice (notice.id)}
          <li class={`notice notice-${notice.kind}`}>
            <span class="notice-glyph" aria-hidden="true">{noticeGlyph(notice.kind)}</span>
            <span class="notice-text">{notice.text}</span>
          </li>
        {/each}
      </ul>
    {/if}

    {#if hasUsage}
      <footer class="turn-foot">
        <span class="foot-label">TURN TOTAL</span>
        <span>{pluralize(turn.steps, 'step')}</span>
        <span class="foot-sep" aria-hidden="true">·</span>
        <span title="Input tokens / output tokens">
          ↑ {formatTokens(turn.usage.inputTokens)} ↓ {formatTokens(turn.usage.outputTokens)}
        </span>
        <span class="foot-sep" aria-hidden="true">·</span>
        <span title="Reported USD cost">{formatCost(turn.usage.costUsd)}</span>
        {#if turn.usage.cacheReadTokens > 0}
          <span class="foot-sep" aria-hidden="true">·</span>
          <span title="Cache-read input tokens">cache {formatTokens(turn.usage.cacheReadTokens)}</span>
        {/if}
      </footer>
    {/if}
  </section>
</article>

<style>
  .turn {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 0;
    animation: tc-rise 200ms ease both;
  }

  .turn + .turn {
    margin-top: 26px;
  }

  .turn-head {
    display: flex;
    align-items: center;
    gap: 9px;
    padding: 0 2px;
    color: var(--muted-2);
    font-family: var(--font-mono);
    font-size: 8.5px;
    font-weight: 600;
    letter-spacing: 0.15em;
  }

  .turn-no {
    color: var(--muted);
  }

  .turn-rule {
    flex: 1;
    height: 1px;
    background-image: repeating-linear-gradient(
      to right,
      var(--line) 0,
      var(--line) 1px,
      transparent 1px,
      transparent 6px
    );
    background-size: 6px 1px;
    opacity: 0.85;
  }

  .turn-time {
    flex: none;
    font-variant-numeric: tabular-nums;
    letter-spacing: 0.06em;
    color: var(--muted-2);
  }

  .request-card {
    position: relative;
    padding: 9px 14px 12px 13px;
    border: 1px solid var(--line);
    border-left: 2px solid var(--copper);
    border-radius: 6px;
    background: var(--panel);
  }

  .request-tag {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-bottom: 5px;
    color: var(--copper);
    font-family: var(--font-mono);
    font-size: 8.5px;
    font-weight: 600;
    letter-spacing: 0.16em;
  }

  .tri {
    font-size: 7px;
    line-height: 1;
  }

  .request-text {
    margin: 0;
    color: var(--text);
    font-size: 13.5px;
    line-height: 1.62;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }

  .response-card {
    position: relative;
    min-width: 0;
    padding: 10px 14px 13px;
    border: 1px solid var(--line);
    border-radius: 6px;
    background: var(--panel);
  }

  .turn.streaming .response-card {
    border-color: var(--line-strong);
  }

  .response-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    min-height: 18px;
    margin-bottom: 7px;
  }

  .response-tag {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    color: var(--mint);
    font-family: var(--font-mono);
    font-size: 8.5px;
    font-weight: 600;
    letter-spacing: 0.16em;
  }

  .resp-dot {
    width: 5px;
    height: 5px;
    border-radius: 50%;
    background: var(--mint);
  }

  .resp-dot.live {
    background: var(--copper);
    animation: tc-pulse 1.1s ease-in-out infinite;
  }

  .response-state {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    color: var(--muted);
    font-family: var(--font-mono);
    font-size: 9px;
    letter-spacing: 0.02em;
    white-space: nowrap;
  }

  .typing {
    display: inline-flex;
    align-items: center;
    gap: 2px;
  }

  .typing i {
    display: block;
    width: 3px;
    height: 3px;
    border-radius: 50%;
    background: var(--copper);
    animation: tc-pulse 1s ease-in-out infinite;
  }

  .typing i:nth-child(2) {
    animation-delay: 140ms;
  }

  .typing i:nth-child(3) {
    animation-delay: 280ms;
  }

  .feed {
    display: flex;
    flex-direction: column;
    gap: 10px;
    min-width: 0;
  }

  .feed:empty {
    display: none;
  }

  .block-text {
    min-width: 0;
  }

  .reasoning {
    min-width: 0;
    border: 1px solid var(--line-soft);
    border-radius: 5px;
    background: rgba(16, 22, 31, 0.55);
  }

  .reasoning summary {
    display: flex;
    align-items: center;
    gap: 7px;
    padding: 5px 9px;
    color: var(--muted);
    font-family: var(--font-mono);
    font-size: 9px;
    letter-spacing: 0.04em;
    cursor: pointer;
    user-select: none;
    list-style: none;
  }

  .reasoning summary::-webkit-details-marker {
    display: none;
  }

  .reasoning summary:hover {
    color: var(--text-soft);
  }

  .reasoning .chev {
    display: inline-block;
    font-size: 9px;
    color: var(--muted-2);
    transition: transform 120ms ease;
  }

  .reasoning[open] .chev {
    transform: rotate(90deg);
  }

  .reason-label {
    font-weight: 600;
    letter-spacing: 0.1em;
    text-transform: uppercase;
    font-size: 8.5px;
  }

  .reason-meta {
    margin-left: auto;
    color: var(--muted-2);
    font-size: 8.5px;
  }

  .reasoning-body {
    max-height: 260px;
    margin: 0;
    padding: 2px 10px 9px 25px;
    overflow-y: auto;
    color: var(--muted);
    font-size: 12px;
    font-style: italic;
    line-height: 1.6;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }

  .compaction {
    min-width: 0;
    padding: 8px 11px 9px;
    border: 1px dashed var(--mint-line);
    border-radius: 5px;
    background: var(--mint-dim);
  }

  .compaction-head {
    display: flex;
    align-items: center;
    gap: 7px;
    margin-bottom: 4px;
  }

  .compaction-glyph {
    color: var(--mint);
    font-family: var(--font-mono);
    font-size: 10px;
  }

  .compaction-head .eyebrow {
    color: var(--mint);
  }

  .compaction-rule {
    flex: 1;
    height: 1px;
    background: var(--mint-line);
    opacity: 0.4;
  }

  .compaction-summary {
    margin: 0;
    color: var(--text-soft);
    font-size: 12px;
    line-height: 1.6;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }

  .response-empty {
    margin: 0 0 6px;
    color: var(--muted);
    font-size: 12px;
    font-style: italic;
  }

  .waiting-bars {
    display: flex;
    flex-direction: column;
    gap: 7px;
    margin: 4px 0 2px;
  }

  .waiting-bars span {
    display: block;
    height: 8px;
    border-radius: 2px;
    background: var(--panel-raised);
    animation: tc-blink 1.4s ease-in-out infinite;
  }

  .waiting-bars span:nth-child(1) {
    width: 78%;
  }

  .waiting-bars span:nth-child(2) {
    width: 92%;
    animation-delay: 160ms;
  }

  .waiting-bars span:nth-child(3) {
    width: 54%;
    animation-delay: 320ms;
  }

  .turn-notices {
    display: flex;
    flex-direction: column;
    gap: 5px;
    margin: 10px 0 0;
    padding: 0;
    list-style: none;
  }

  .notice {
    display: flex;
    align-items: flex-start;
    gap: 7px;
    padding: 5px 8px;
    border-left: 2px solid var(--line-strong);
    border-radius: 0 3px 3px 0;
    background: rgba(16, 22, 31, 0.6);
    color: var(--text-soft);
    font-size: 11.5px;
    line-height: 1.5;
    overflow-wrap: anywhere;
  }

  .notice-glyph {
    flex: none;
    width: 12px;
    margin-top: 1px;
    font-family: var(--font-mono);
    font-size: 9px;
    text-align: center;
    color: var(--muted);
  }

  .notice-success {
    border-left-color: var(--success);
  }

  .notice-success .notice-glyph {
    color: var(--success);
  }

  .notice-info {
    border-left-color: var(--mint);
  }

  .notice-info .notice-glyph {
    color: var(--mint);
  }

  .notice-warning {
    border-left-color: var(--warning);
  }

  .notice-warning .notice-glyph {
    color: var(--warning);
  }

  .notice-error {
    border-left-color: var(--danger);
    background: var(--danger-dim);
  }

  .notice-error .notice-glyph {
    color: var(--danger);
  }

  .turn-foot {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    margin-top: 11px;
    padding-top: 8px;
    border-top: 1px dotted var(--line);
    color: var(--muted);
    font-family: var(--font-mono);
    font-size: 8.5px;
    letter-spacing: 0.03em;
    font-variant-numeric: tabular-nums;
  }

  .foot-label {
    font-weight: 600;
    letter-spacing: 0.13em;
    color: var(--muted-2);
  }

  .foot-sep {
    color: var(--muted-2);
  }
</style>
