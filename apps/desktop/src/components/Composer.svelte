<script lang="ts">
  import { onMount } from 'svelte';

  let {
    value = $bindable(''),
    busy,
    cancelling,
    statusText,
    canSend,
    locked,
    focusSignal = 0,
    onSend,
    onCancel,
  }: {
    value?: string;
    busy: boolean;
    cancelling: boolean;
    statusText: string;
    canSend: boolean;
    locked: boolean;
    focusSignal?: number;
    onSend: () => void;
    onCancel: () => void;
  } = $props();

  let textarea: HTMLTextAreaElement | undefined = $state();
  let appliedSignal = -1;

  const MAX_HEIGHT = 192;
  const MIN_HEIGHT = 46;

  function resize() {
    if (!textarea) {
      return;
    }
    textarea.style.height = 'auto';
    const next = Math.min(Math.max(textarea.scrollHeight, MIN_HEIGHT), MAX_HEIGHT);
    textarea.style.height = `${next}px`;
    textarea.style.overflowY = textarea.scrollHeight > MAX_HEIGHT ? 'auto' : 'hidden';
  }

  $effect(() => {
    // Re-measure whenever the bound draft changes (typing, hint chip, send).
    void value;
    resize();
  });

  $effect(() => {
    const signal = focusSignal;
    if (signal !== appliedSignal) {
      appliedSignal = signal;
      if (signal > 0 && textarea) {
        queueMicrotask(() => {
          if (!textarea) {
            return;
          }
          textarea.focus();
          const end = textarea.value.length;
          textarea.setSelectionRange(end, end);
          resize();
        });
      }
    }
  });

  onMount(() => {
    const onResize = () => resize();
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  });

  function handleKeydown(event: KeyboardEvent) {
    if (event.key !== 'Enter') {
      return;
    }
    if (event.isComposing || event.keyCode === 229) {
      return;
    }
    if (event.shiftKey) {
      return;
    }
    // While a turn is running, while syncing, or with an empty draft, Enter is
    // an ordinary newline: sending is guarded, drafting stays possible.
    if (busy || locked || !canSend) {
      return;
    }
    event.preventDefault();
    onSend();
  }

  function handleSubmit(event: SubmitEvent) {
    event.preventDefault();
    if (!busy && !locked && canSend) {
      onSend();
    }
  }
</script>

<form class="composer" onsubmit={handleSubmit} novalidate>
  <div class="composer-head">
    <span class="eyebrow composer-label">Composer</span>
    {#if busy}
      <span class="composer-status">
        <span class="pulse-dot" aria-hidden="true"></span>
        {statusText || 'Streaming…'}
      </span>
    {:else if locked}
      <span class="composer-status">
        <span class="spinner" aria-hidden="true"></span>
        Syncing workspace…
      </span>
    {:else}
      <span class="composer-hint">Enter sends · Shift+Enter newline · ⌘/Ctrl+Enter sends</span>
    {/if}
  </div>

  <div class="composer-box" class:busy class:locked>
    <textarea
      bind:this={textarea}
      class="composer-input"
      bind:value
      rows="1"
      placeholder="Describe the next change…"
      aria-label="Prompt"
      spellcheck="true"
      onkeydown={handleKeydown}
      disabled={locked}
    ></textarea>
    <div class="composer-actions">
      {#if busy}
        <button
          type="button"
          class="btn btn-danger stop-btn"
          onclick={onCancel}
          disabled={cancelling}
        >
          <span class="stop-glyph" aria-hidden="true">■</span>
          {cancelling ? 'Stopping…' : 'Stop'}
        </button>
      {:else}
        <button
          type="submit"
          class="btn btn-primary send-btn"
          disabled={!canSend || locked}
        >
          Send
          <span class="send-arrow" aria-hidden="true">↵</span>
        </button>
      {/if}
    </div>
  </div>

  <div class="composer-foot">
    {#if busy}
      <span>Turn in flight — draft the next change while it runs; Stop cancels the active turn.</span>
    {:else if locked}
      <span>Refreshing workspace state. The composer unlocks as soon as the runtime responds.</span>
    {:else if value.trim().length === 0}
      <span>Nothing runs until you press Enter or Send.</span>
    {:else}
      <span>{value.length} characters · Enter to send, Shift+Enter for a newline.</span>
    {/if}
  </div>
</form>

<style>
  .composer {
    flex: none;
    padding: 9px 18px 11px;
    border-top: 1px solid var(--line);
    background: var(--ink);
  }

  .composer-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    min-height: 16px;
    margin-bottom: 6px;
  }

  .composer-label {
    color: var(--muted-2);
  }

  .composer-hint {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--muted-2);
    font-family: var(--font-mono);
    font-size: 8.5px;
    letter-spacing: 0.02em;
  }

  .composer-status {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--copper);
    font-family: var(--font-mono);
    font-size: 9px;
    letter-spacing: 0.02em;
  }

  .pulse-dot {
    width: 6px;
    height: 6px;
    flex: none;
    border-radius: 50%;
    background: var(--copper);
    animation: tc-pulse 1.1s ease-in-out infinite;
  }

  .composer-box {
    display: flex;
    align-items: flex-end;
    gap: 8px;
    padding: 7px 8px 7px 12px;
    border: 1px solid var(--line-strong);
    border-radius: 8px;
    background: var(--panel);
    transition:
      border-color 130ms ease,
      box-shadow 130ms ease;
  }

  .composer-box:focus-within {
    border-color: var(--copper-line);
    box-shadow: 0 0 0 3px rgba(255, 176, 102, 0.09);
  }

  .composer-box.busy {
    border-color: var(--line-strong);
  }

  .composer-box.locked {
    opacity: 0.68;
  }

  .composer-input {
    flex: 1;
    min-width: 0;
    height: 46px;
    max-height: 192px;
    padding: 4px 0;
    border: 0;
    background: transparent;
    color: var(--text);
    font-family: var(--font-ui);
    font-size: 14px;
    line-height: 1.55;
    resize: none;
    outline: none;
  }

  .composer-input:focus-visible {
    outline: none;
  }

  .composer-input::placeholder {
    color: var(--muted-2);
  }

  .composer-actions {
    display: flex;
    align-items: center;
    gap: 6px;
    flex: none;
    padding-bottom: 1px;
  }

  .send-btn,
  .stop-btn {
    min-height: 34px;
    padding: 0 12px;
  }

  .send-arrow {
    font-family: var(--font-mono);
    font-size: 10px;
    line-height: 1;
    opacity: 0.8;
  }

  .stop-glyph {
    font-size: 8px;
    line-height: 1;
  }

  .composer-foot {
    min-height: 14px;
    margin-top: 6px;
    overflow-wrap: anywhere;
    color: var(--muted-2);
    font-family: var(--font-mono);
    font-size: 8.5px;
    letter-spacing: 0.02em;
    line-height: 1.45;
  }

  @media (max-width: 1080px) {
    .composer {
      padding-left: 12px;
      padding-right: 12px;
    }

    .composer-hint {
      display: none;
    }
  }
</style>
