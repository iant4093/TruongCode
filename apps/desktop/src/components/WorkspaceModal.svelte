<script lang="ts">
  // Workspace path editor. There is no native directory picker command in the
  // desktop host, so the rail's workspace path opens this small focus-trapped
  // dialog and `open_workspace(path)` does the work.
  import { onMount, tick } from 'svelte';

  let {
    currentPath,
    busy,
    error,
    onCancel,
    onSubmit,
  }: {
    currentPath: string;
    busy: boolean;
    error: string | null;
    onCancel: () => void;
    onSubmit: (path: string) => Promise<void> | void;
  } = $props();

  let path = $state('');
  let validation = $state<string | null>(null);
  let panel: HTMLDivElement | undefined = $state();
  let input: HTMLInputElement | undefined = $state();

  let previousFocus: HTMLElement | null = null;

  const shownError = $derived(error ?? null);

  function focusable(): HTMLElement[] {
    if (!panel) {
      return [];
    }
    return Array.from(
      panel.querySelectorAll<HTMLElement>(
        'input:not([disabled]), button:not([disabled]), [href], select:not([disabled]), textarea:not([disabled])',
      ),
    );
  }

  function submit(event: SubmitEvent) {
    event.preventDefault();
    if (busy) {
      return;
    }
    const value = path.trim();
    if (value.length === 0) {
      validation = 'Enter an absolute directory path first.';
      input?.focus();
      return;
    }
    validation = null;
    void onSubmit(value);
  }

  function handleWindowKeydown(event: KeyboardEvent) {
    if (event.key === 'Escape') {
      if (!busy) {
        event.preventDefault();
        event.stopPropagation();
        onCancel();
      }
      return;
    }
    if (event.key !== 'Tab') {
      return;
    }
    const items = focusable();
    if (items.length === 0) {
      event.preventDefault();
      panel?.focus();
      return;
    }
    const first = items[0];
    const last = items[items.length - 1];
    const active = document.activeElement;
    const inside = panel !== undefined && active instanceof Node && panel.contains(active);
    if (event.shiftKey) {
      if (!inside || active === first) {
        event.preventDefault();
        last.focus();
      }
    } else if (!inside || active === last) {
      event.preventDefault();
      first.focus();
    }
  }

  onMount(() => {
    previousFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    path = currentPath;
    void tick().then(() => {
      input?.focus();
      input?.select();
    });
    window.addEventListener('keydown', handleWindowKeydown, true);
    return () => {
      window.removeEventListener('keydown', handleWindowKeydown, true);
      if (previousFocus && previousFocus.isConnected) {
        previousFocus.focus();
      }
    };
  });
</script>

<div class="modal-backdrop">
  <div
    class="workspace-modal"
    bind:this={panel}
    role="dialog"
    aria-modal="true"
    aria-labelledby="workspace-title"
    aria-describedby="workspace-desc"
    tabindex="-1"
  >
    <div class="modal-ruler" aria-hidden="true"></div>

    <header class="modal-head">
      <div class="modal-eyebrow">
        <span class="eyebrow-glyph" aria-hidden="true">▸</span>
        <span>WORKSPACE</span>
      </div>
      <h2 id="workspace-title">Open a project folder.</h2>
      <p id="workspace-desc" class="modal-lede">
        Sessions, snapshots and agent files are scoped to this directory. Paths are resolved
        locally on this machine; nothing is uploaded.
      </p>
    </header>

    <form class="workspace-form" onsubmit={submit} novalidate>
      <label class="field-label" for="workspace-path-input">Workspace path</label>
      <input
        id="workspace-path-input"
        bind:this={input}
        class="text-input"
        type="text"
        bind:value={path}
        placeholder="/absolute/path/to/project"
        spellcheck="false"
        autocomplete="off"
        autocapitalize="off"
        disabled={busy}
        aria-invalid={validation || shownError ? 'true' : undefined}
        aria-describedby="workspace-path-hint"
      />
      <p id="workspace-path-hint" class="field-hint">
        Absolute directory path. The active turn is cancelled before the runtime rebuilds for the
        new workspace.
      </p>
      {#if validation}
        <p class="field-error" role="alert">{validation}</p>
      {/if}
      {#if shownError}
        <p class="field-error field-error-runtime" role="alert">{shownError}</p>
      {/if}
      {#if busy}
        <p class="modal-busy" role="status">
          <span class="spinner" aria-hidden="true"></span>
          Rebuilding the local runtime for this workspace…
        </p>
      {/if}

      <div class="modal-actions">
        <button type="button" class="btn" onclick={onCancel} disabled={busy}>Cancel</button>
        <button type="submit" class="btn btn-primary" disabled={busy}>
          {busy ? 'Opening…' : 'Open workspace'}
        </button>
      </div>
    </form>

    <footer class="modal-foot">
      <span><kbd class="keycap">Enter</kbd> open</span>
      <span><kbd class="keycap">Esc</kbd> cancel</span>
      <span class="modal-foot-note">
        Current: <code title={currentPath}>{currentPath || 'none'}</code>
      </span>
    </footer>
  </div>
</div>

<style>
  .modal-backdrop {
    position: fixed;
    inset: 0;
    z-index: 80;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 18px;
    background: rgba(6, 8, 12, 0.76);
    backdrop-filter: blur(2px);
    animation: tc-rise 140ms ease both;
  }

  .workspace-modal {
    position: relative;
    width: min(560px, 100%);
    max-height: calc(100vh - 36px);
    overflow-y: auto;
    padding: 22px 22px 15px;
    border: 1px solid var(--line-strong);
    border-radius: 10px;
    background: var(--panel);
    box-shadow: var(--shadow);
    animation: tc-rise 160ms ease both;
  }

  .workspace-modal:focus-visible {
    outline: 2px solid var(--copper);
    outline-offset: 2px;
  }

  .modal-ruler {
    position: absolute;
    top: 0;
    left: 26px;
    right: 26px;
    height: 4px;
    background-image: repeating-linear-gradient(
      to right,
      var(--copper-line) 0,
      var(--copper-line) 1px,
      transparent 1px,
      transparent 8px
    );
    background-size: 8px 4px;
    opacity: 0.85;
  }

  .modal-eyebrow {
    display: flex;
    align-items: center;
    gap: 7px;
    margin-bottom: 10px;
    color: var(--copper);
    font-family: var(--font-mono);
    font-size: 9px;
    font-weight: 600;
    letter-spacing: 0.16em;
  }

  .eyebrow-glyph {
    color: var(--copper);
    font-size: 10px;
  }

  .modal-head h2 {
    margin: 0;
    font-size: 20px;
    font-weight: 650;
    letter-spacing: -0.025em;
    line-height: 1.2;
    color: var(--text);
  }

  .modal-lede {
    margin: 8px 0 15px;
    max-width: 58ch;
    color: var(--text-soft);
    font-size: 12.5px;
    line-height: 1.6;
  }

  .workspace-form {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .field-label {
    font-family: var(--font-mono);
    font-size: 9px;
    font-weight: 600;
    letter-spacing: 0.13em;
    text-transform: uppercase;
    color: var(--muted);
  }

  .text-input {
    width: 100%;
    min-height: 36px;
    padding: 0 11px;
    border: 1px solid var(--line);
    border-radius: 5px;
    background: var(--ink);
    color: var(--text);
    font-family: var(--font-mono);
    font-size: 12px;
    transition: border-color 120ms ease;
  }

  .text-input::placeholder {
    color: var(--muted-2);
  }

  .text-input:focus {
    border-color: var(--copper-line);
  }

  .text-input:disabled {
    opacity: 0.6;
  }

  .field-hint {
    margin: 0;
    color: var(--muted);
    font-size: 11px;
    line-height: 1.5;
  }

  .field-error {
    margin: 2px 0 0;
    color: var(--danger);
    font-size: 11.5px;
    line-height: 1.5;
    overflow-wrap: anywhere;
  }

  .field-error-runtime {
    max-height: 130px;
    overflow-y: auto;
    padding: 6px 8px;
    border-left: 2px solid var(--danger);
    border-radius: 0 3px 3px 0;
    background: var(--danger-dim);
    font-family: var(--font-mono);
    font-size: 10.5px;
    white-space: pre-wrap;
  }

  .modal-busy {
    display: flex;
    align-items: center;
    gap: 7px;
    margin: 4px 0 0;
    color: var(--mint);
    font-family: var(--font-mono);
    font-size: 9px;
    letter-spacing: 0.02em;
  }

  .modal-actions {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 10px;
  }

  .modal-foot {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 12px;
    margin-top: 14px;
    padding-top: 10px;
    border-top: 1px solid var(--line-soft);
    color: var(--muted);
    font-family: var(--font-mono);
    font-size: 8.5px;
    letter-spacing: 0.02em;
  }

  .modal-foot > span {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    white-space: nowrap;
  }

  .keycap {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-width: 17px;
    height: 17px;
    padding: 0 4px;
    border: 1px solid var(--line-strong);
    border-bottom-width: 2px;
    border-radius: 3px;
    background: var(--panel-raised);
    color: var(--text-soft);
    font-family: var(--font-mono);
    font-size: 8.5px;
    font-weight: 600;
    line-height: 1;
  }

  .modal-foot-note {
    margin-left: auto;
    min-width: 0;
    max-width: 100%;
    color: var(--muted-2);
  }

  .modal-foot-note code {
    display: inline-block;
    max-width: 240px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    vertical-align: bottom;
    color: var(--muted);
    font-family: var(--font-mono);
    font-size: 8.5px;
  }

  @media (max-width: 620px) {
    .workspace-modal {
      padding: 18px 15px 13px;
    }

    .modal-foot-note {
      margin-left: 0;
    }
  }
</style>
