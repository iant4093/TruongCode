<script lang="ts">
  // Focus-trapped permission dialog. Stays mounted (and visible) while a
  // decision is in flight until the runtime's `permission_resolved` event
  // removes the request from the queue (the host keys this component by
  // request id, so a queued follow-up gets a fresh dialog).
  import { onMount } from 'svelte';
  import type { PermissionDecision, PermissionRequest } from '../contract';
  import { PERMISSION_CHOICES, choiceForKey, permissionActionLabel } from '../lib/permission';

  let {
    request,
    onDecide,
  }: {
    request: PermissionRequest;
    onDecide: (
      decision: PermissionDecision,
    ) => Promise<{ ok: boolean; message?: string }>;
  } = $props();

  let submitting = $state(false);
  let awaiting = $state(false);
  let chosen = $state<PermissionDecision | null>(null);
  let error = $state<string | null>(null);
  let panel: HTMLDivElement | undefined = $state();

  let destroyed = false;
  let previousFocus: HTMLElement | null = null;

  function focusableButtons(): HTMLButtonElement[] {
    if (!panel) {
      return [];
    }
    return Array.from(panel.querySelectorAll<HTMLButtonElement>('button:not([disabled])'));
  }

  function focusDecision(decision: PermissionDecision) {
    panel?.querySelector<HTMLButtonElement>(`[data-decision="${decision}"]`)?.focus();
  }

  async function decide(decision: PermissionDecision) {
    if (submitting || awaiting) {
      return;
    }
    submitting = true;
    chosen = decision;
    error = null;
    try {
      const result = await onDecide(decision);
      if (destroyed) {
        return;
      }
      if (result.ok) {
        submitting = false;
        awaiting = true;
        // Buttons are disabled while awaiting; keep focus inside the dialog.
        if (focusableButtons().length === 0) {
          panel?.focus();
        }
        return;
      }
      submitting = false;
      awaiting = false;
      chosen = null;
      error = result.message ?? 'The runtime did not accept that decision.';
      focusDecision('allow');
    } catch {
      if (destroyed) {
        return;
      }
      submitting = false;
      awaiting = false;
      chosen = null;
      error = 'Unexpected error while sending the decision.';
      focusDecision('allow');
    }
  }

  function handleWindowKeydown(event: KeyboardEvent) {
    if (event.key === 'Tab') {
      const buttons = focusableButtons();
      if (buttons.length === 0) {
        event.preventDefault();
        panel?.focus();
        return;
      }
      const first = buttons[0];
      const last = buttons[buttons.length - 1];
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
      return;
    }
    if (event.metaKey || event.ctrlKey || event.altKey || event.repeat) {
      return;
    }
    if (submitting || awaiting) {
      return;
    }
    const choice = choiceForKey(event.key);
    if (!choice) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    void decide(choice.decision);
  }

  onMount(() => {
    previousFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    focusDecision('allow');
    window.addEventListener('keydown', handleWindowKeydown, true);
    return () => {
      destroyed = true;
      window.removeEventListener('keydown', handleWindowKeydown, true);
      if (previousFocus && previousFocus.isConnected) {
        previousFocus.focus();
      }
    };
  });
</script>

<div class="modal-backdrop">
  <div
    class="permission-modal"
    bind:this={panel}
    role="dialog"
    aria-modal="true"
    aria-labelledby="permission-title"
    aria-describedby="permission-desc"
    tabindex="-1"
  >
    <div class="modal-ruler" aria-hidden="true"></div>

    <header class="modal-head">
      <div class="modal-eyebrow">
        <span class="warning-mark" aria-hidden="true">!</span>
        <span>PERMISSION REQUIRED</span>
      </div>
      <h2 id="permission-title">The runtime needs your approval.</h2>
      <p id="permission-desc" class="modal-lede">
        TruongCode paused this turn before running the action below. Nothing happens to your
        workspace until you choose.
      </p>
    </header>

    <div class="perm-detail">
      <div class="perm-row">
        <span class="field-label">ACTION</span>
        <span class="action-badge">{permissionActionLabel(request.action).toUpperCase()}</span>
      </div>
      <div class="perm-row">
        <span class="field-label">TARGET</span>
        <code class="perm-target">{request.target}</code>
      </div>
      {#if request.description}
        <div class="perm-row">
          <span class="field-label">WHY</span>
          <span class="perm-desc">{request.description}</span>
        </div>
      {/if}
    </div>

    <div class="perm-choices" role="group" aria-label="Permission decision">
      {#each PERMISSION_CHOICES as choice (choice.decision)}
        <button
          type="button"
          class={`perm-choice tone-${choice.tone}`}
          class:chosen={chosen === choice.decision && (submitting || awaiting)}
          data-decision={choice.decision}
          disabled={submitting || awaiting}
          onclick={() => void decide(choice.decision)}
        >
          <kbd class="choice-key">{choice.hint}</kbd>
          <span class="choice-body">
            <span class="choice-label">{choice.label}</span>
            <span class="choice-desc">{choice.description}</span>
          </span>
          {#if chosen === choice.decision && (submitting || awaiting)}
            <span class="choice-state">{awaiting ? 'Confirming…' : 'Sending…'}</span>
          {/if}
        </button>
      {/each}
    </div>

    {#if awaiting}
      <p class="perm-awaiting" role="status">
        <span class="spinner" aria-hidden="true"></span>
        <span>Decision sent — waiting for the runtime to confirm…</span>
      </p>
    {/if}

    {#if error}
      <p class="perm-error" role="alert">{error} Try again or choose another option.</p>
    {/if}

    <footer class="modal-foot">
      <span><kbd class="keycap">Y</kbd> allow once</span>
      <span><kbd class="keycap">A</kbd> always allow</span>
      <span><kbd class="keycap">N</kbd> / <kbd class="keycap">Esc</kbd> deny</span>
      <span class="modal-foot-note">Focus stays in this dialog until the request resolves.</span>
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

  .permission-modal {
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

  .permission-modal:focus-visible {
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

  .warning-mark {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 17px;
    height: 17px;
    border: 1px solid var(--copper-line);
    border-radius: 3px;
    background: var(--copper-dim);
    color: var(--copper);
    font-size: 10px;
    font-weight: 700;
    line-height: 1;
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
    margin: 8px 0 14px;
    max-width: 56ch;
    color: var(--text-soft);
    font-size: 12.5px;
    line-height: 1.6;
  }

  .perm-detail {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px 12px;
    border: 1px solid var(--line);
    border-radius: 6px;
    background: var(--ink);
  }

  .perm-row {
    display: flex;
    align-items: flex-start;
    gap: 10px;
    min-width: 0;
  }

  .field-label {
    flex: none;
    width: 46px;
    padding-top: 3px;
    color: var(--muted-2);
    font-family: var(--font-mono);
    font-size: 8px;
    font-weight: 600;
    letter-spacing: 0.13em;
  }

  .action-badge {
    flex: none;
    padding: 2px 6px;
    border: 1px solid var(--copper-line);
    border-radius: 3px;
    background: var(--copper-dim);
    color: var(--copper-soft);
    font-family: var(--font-mono);
    font-size: 9.5px;
    font-weight: 650;
    letter-spacing: 0.1em;
    line-height: 1.5;
  }

  .perm-target {
    flex: 1;
    min-width: 0;
    padding: 2px 6px;
    border: 1px solid var(--line-soft);
    border-radius: 3px;
    background: var(--panel-raised);
    color: var(--text);
    font-family: var(--font-mono);
    font-size: 11px;
    line-height: 1.55;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }

  .perm-desc {
    flex: 1;
    min-width: 0;
    padding-top: 1px;
    color: var(--text-soft);
    font-size: 12px;
    line-height: 1.5;
    overflow-wrap: anywhere;
  }

  .perm-choices {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin-top: 14px;
  }

  .perm-choice {
    display: flex;
    align-items: center;
    gap: 10px;
    width: 100%;
    padding: 9px 11px;
    border: 1px solid var(--line);
    border-radius: 6px;
    background: var(--panel-raised);
    color: var(--text);
    text-align: left;
    cursor: pointer;
    transition:
      background-color 110ms ease,
      border-color 110ms ease,
      opacity 110ms ease;
  }

  .perm-choice:disabled {
    cursor: default;
    opacity: 0.42;
  }

  .perm-choice.chosen {
    opacity: 1;
  }

  .tone-primary {
    border-color: var(--copper-line);
    background: var(--copper-dim);
  }

  .tone-primary:hover:not(:disabled) {
    border-color: var(--copper);
    background: rgba(255, 176, 102, 0.19);
  }

  .tone-secondary {
    border-color: var(--mint-line);
    background: var(--mint-dim);
  }

  .tone-secondary:hover:not(:disabled) {
    border-color: var(--mint);
    background: rgba(96, 214, 199, 0.17);
  }

  .tone-danger:hover:not(:disabled) {
    border-color: var(--danger-line);
    background: var(--danger-dim);
  }

  .choice-key {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 22px;
    height: 22px;
    flex: none;
    border: 1px solid var(--line-strong);
    border-bottom-width: 2px;
    border-radius: 4px;
    background: var(--ink);
    color: var(--text-soft);
    font-family: var(--font-mono);
    font-size: 10px;
    font-weight: 600;
    line-height: 1;
  }

  .tone-primary .choice-key {
    border-color: var(--copper-line);
    color: var(--copper-soft);
  }

  .tone-secondary .choice-key {
    border-color: var(--mint-line);
    color: var(--mint);
  }

  .tone-danger .choice-key {
    border-color: var(--line-strong);
    color: var(--danger);
  }

  .choice-body {
    display: flex;
    flex-direction: column;
    gap: 2px;
    flex: 1;
    min-width: 0;
  }

  .choice-label {
    font-size: 12.5px;
    font-weight: 620;
    line-height: 1.35;
    color: var(--text);
  }

  .choice-desc {
    color: var(--muted);
    font-size: 10.5px;
    line-height: 1.45;
  }

  .choice-state {
    flex: none;
    margin-left: auto;
    color: var(--copper);
    font-family: var(--font-mono);
    font-size: 8.5px;
    letter-spacing: 0.04em;
    white-space: nowrap;
  }

  .perm-awaiting {
    display: flex;
    align-items: center;
    gap: 7px;
    margin: 10px 2px 0;
    color: var(--mint);
    font-family: var(--font-mono);
    font-size: 9px;
    letter-spacing: 0.02em;
    line-height: 1.5;
  }

  .perm-error {
    margin: 10px 0 0;
    padding: 7px 9px;
    border-left: 2px solid var(--danger);
    border-radius: 0 3px 3px 0;
    background: var(--danger-dim);
    color: #ffd2d2;
    font-size: 11.5px;
    line-height: 1.5;
    overflow-wrap: anywhere;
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
    color: var(--muted-2);
  }

  @media (max-width: 620px) {
    .permission-modal {
      padding: 18px 15px 13px;
    }

    .modal-foot-note {
      margin-left: 0;
    }
  }
</style>
