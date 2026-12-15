<script lang="ts">
  import { onMount, tick } from 'svelte';
  import type { ModelDto } from '../contract';
  import { formatContextWindow, formatCost, shortModelName } from '../lib/format';

  let {
    models,
    modelId,
    disabled = false,
    busy = false,
    onSelect,
  }: {
    models: ModelDto[];
    modelId: string;
    disabled?: boolean;
    busy?: boolean;
    onSelect: (modelId: string) => void;
  } = $props();

  let open = $state(false);
  let root: HTMLDivElement | undefined = $state();
  let trigger: HTMLButtonElement | undefined = $state();
  let menu: HTMLDivElement | undefined = $state();

  async function toggle() {
    if (disabled) {
      return;
    }
    open = !open;
    if (open) {
      await tick();
      const target =
        menu?.querySelector<HTMLButtonElement>('[data-model-option][aria-pressed="true"]') ??
        menu?.querySelector<HTMLButtonElement>('[data-model-option]');
      target?.focus();
    }
  }

  function close(refocus = true) {
    if (!open) {
      return;
    }
    open = false;
    if (refocus) {
      trigger?.focus();
    }
  }

  function choose(id: string) {
    if (disabled || id === modelId) {
      close();
      return;
    }
    open = false;
    onSelect(id);
    trigger?.focus();
  }

  function onWindowPointerDown(event: PointerEvent) {
    if (!open) {
      return;
    }
    if (root && event.target instanceof Node && root.contains(event.target)) {
      return;
    }
    open = false;
  }

  function onWindowKeydown(event: KeyboardEvent) {
    if (open && event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      close();
    }
  }

  function onMenuKeydown(event: KeyboardEvent) {
    if (!menu || event.key === 'Escape') {
      return;
    }
    const options = Array.from(menu.querySelectorAll<HTMLButtonElement>('[data-model-option]'));
    if (options.length === 0) {
      return;
    }
    const index = options.indexOf(document.activeElement as HTMLButtonElement);
    if (event.key === 'ArrowDown') {
      event.preventDefault();
      options[(Math.max(index, -1) + 1) % options.length]?.focus();
    } else if (event.key === 'ArrowUp') {
      event.preventDefault();
      options[(index <= 0 ? options.length : index) - 1]?.focus();
    } else if (event.key === 'Home') {
      event.preventDefault();
      options[0]?.focus();
    } else if (event.key === 'End') {
      event.preventDefault();
      options[options.length - 1]?.focus();
    } else if (event.key === 'Tab') {
      close(false);
    }
  }

  onMount(() => {
    window.addEventListener('pointerdown', onWindowPointerDown, true);
    window.addEventListener('keydown', onWindowKeydown, true);
    return () => {
      window.removeEventListener('pointerdown', onWindowPointerDown, true);
      window.removeEventListener('keydown', onWindowKeydown, true);
    };
  });

  $effect(() => {
    if (disabled && open) {
      open = false;
    }
  });
</script>

<div class="model-picker" bind:this={root}>
  <button
    type="button"
    class="model-chip"
    class:open
    bind:this={trigger}
    aria-haspopup="true"
    aria-expanded={open}
    aria-label={`Model: ${modelId || 'none selected'}. Change model`}
    onclick={() => void toggle()}
    disabled={disabled}
    title="Change model"
  >
    <span class="chip-label">MODEL</span>
    <span class="chip-value">{shortModelName(modelId) || 'No model'}</span>
    <span class="chip-caret" aria-hidden="true">▾</span>
  </button>

  {#if open}
    <div
      class="model-menu"
      bind:this={menu}
      role="group"
      aria-label="Choose a model"
    >
      <div class="menu-head">
        <span class="eyebrow">Model catalog</span>
        <span class="menu-count">{models.length} loaded</span>
      </div>
      {#if models.length === 0}
        <p class="menu-empty">
          The runtime catalog is empty. Check <code>config/models.toml</code>.
        </p>
      {:else}
        <div class="menu-list">
          {#each models as model (model.id)}
            {@const selected = model.id === modelId}
            <button
              type="button"
              class="model-option"
              class:selected
              data-model-option={model.id}
              aria-pressed={selected}
              onclick={() => choose(model.id)}
              onkeydown={onMenuKeydown}
            >
              <span class="option-head">
                <span class="option-name">{model.id}</span>
                <span class="option-provider">{model.provider}</span>
                {#if selected}
                  <span class="flag current">current</span>
                {/if}
              </span>
              <span class="option-meta">
                <span>{formatContextWindow(model.context_window)} ctx</span>
                <span class="sep" aria-hidden="true">·</span>
                <span>{formatCost(model.input_cost_per_mtok)} in / {formatCost(model.output_cost_per_mtok)} out per Mtok</span>
              </span>
              <span class="option-flags">
                {#if model.supports_thinking}
                  <span class="flag">thinking</span>
                {/if}
                {#if model.supports_caching}
                  <span class="flag">caching</span>
                {/if}
                <span class="flag quiet">{model.max_output} max out</span>
              </span>
            </button>
          {/each}
        </div>
      {/if}
      <div class="menu-foot">
        {busy
          ? 'Switching models cancels the active turn.'
          : 'Switching models rebuilds the local provider bridge.'}
      </div>
    </div>
  {/if}
</div>

<style>
  .model-picker {
    position: relative;
    display: inline-flex;
  }

  .model-chip {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    min-height: 30px;
    max-width: 230px;
    padding: 0 9px;
    border: 1px solid var(--line);
    border-radius: 4px;
    background: var(--panel);
    color: var(--text-soft);
    cursor: pointer;
    transition:
      border-color 120ms ease,
      background-color 120ms ease;
  }

  .model-chip:hover:not(:disabled),
  .model-chip.open {
    border-color: var(--copper-line);
    background: var(--panel-raised);
  }

  .model-chip:disabled {
    opacity: 0.5;
    cursor: default;
  }

  .chip-label {
    flex: none;
    font-family: var(--font-mono);
    font-size: 8px;
    font-weight: 600;
    letter-spacing: 0.13em;
    color: var(--muted);
  }

  .chip-value {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--font-mono);
    font-size: 10.5px;
    font-weight: 600;
    color: var(--text);
  }

  .chip-caret {
    flex: none;
    color: var(--copper);
    font-size: 9px;
    line-height: 1;
    transition: transform 120ms ease;
  }

  .model-chip.open .chip-caret {
    transform: rotate(180deg);
  }

  .model-menu {
    position: absolute;
    top: calc(100% + 7px);
    right: 0;
    z-index: 45;
    width: min(390px, calc(100vw - 32px));
    padding: 6px;
    border: 1px solid var(--line-strong);
    border-radius: 7px;
    background: var(--panel);
    box-shadow: var(--shadow);
    animation: tc-rise 120ms ease both;
  }

  .menu-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 5px 7px 8px;
  }

  .menu-count {
    font-family: var(--font-mono);
    font-size: 8.5px;
    color: var(--muted-2);
  }

  .menu-list {
    display: flex;
    flex-direction: column;
    gap: 2px;
    max-height: 330px;
    overflow-y: auto;
  }

  .model-option {
    display: flex;
    flex-direction: column;
    gap: 4px;
    width: 100%;
    padding: 8px 9px;
    border: 1px solid transparent;
    border-radius: 4px;
    background: transparent;
    color: var(--text-soft);
    text-align: left;
    cursor: pointer;
    transition:
      background-color 110ms ease,
      border-color 110ms ease;
  }

  .model-option:hover {
    background: var(--panel-raised);
  }

  .model-option.selected {
    border-color: var(--copper-line);
    background: var(--copper-dim);
  }

  .option-head {
    display: flex;
    align-items: center;
    gap: 7px;
    min-width: 0;
  }

  .option-name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--font-mono);
    font-size: 11.5px;
    font-weight: 650;
    color: var(--text);
  }

  .option-provider {
    flex: none;
    padding: 1px 4px;
    border: 1px solid var(--line);
    border-radius: 2px;
    color: var(--muted);
    font-family: var(--font-mono);
    font-size: 8px;
    letter-spacing: 0.06em;
    text-transform: uppercase;
  }

  .option-meta {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px;
    font-family: var(--font-mono);
    font-size: 9px;
    line-height: 1.4;
    color: var(--muted);
  }

  .option-flags {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }

  .flag {
    padding: 0 4px;
    border: 1px solid var(--line-soft);
    border-radius: 2px;
    color: var(--muted);
    font-family: var(--font-mono);
    font-size: 8px;
    letter-spacing: 0.04em;
    line-height: 1.5;
  }

  .flag.current {
    border-color: var(--copper-line);
    color: var(--copper-soft);
  }

  .flag.quiet {
    border-color: transparent;
    color: var(--muted-2);
    padding-left: 0;
  }

  .sep {
    color: var(--muted-2);
  }

  .menu-empty {
    margin: 4px 7px 8px;
    color: var(--muted);
    font-size: 11.5px;
    line-height: 1.55;
  }

  .menu-empty code {
    padding: 0.08em 0.34em;
    border: 1px solid var(--line-soft);
    border-radius: 3px;
    background: var(--inline-bg);
    color: var(--copper-soft);
    font-family: var(--font-mono);
    font-size: 0.9em;
  }

  .menu-foot {
    margin-top: 6px;
    padding: 7px 7px 3px;
    border-top: 1px solid var(--line-soft);
    font-family: var(--font-mono);
    font-size: 8.5px;
    letter-spacing: 0.03em;
    color: var(--muted-2);
  }
</style>
