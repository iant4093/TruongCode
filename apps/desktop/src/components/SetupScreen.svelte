<script lang="ts">
  import BrandMark from './BrandMark.svelte';

  let {
    error,
    busy,
    onRetry,
    onOpenWorkspace,
  }: {
    error: string;
    busy: boolean;
    onRetry: () => Promise<void>;
    onOpenWorkspace: (path: string) => Promise<void>;
  } = $props();

  let path = $state('');
  let validation = $state<string | null>(null);

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (busy) {
      return;
    }
    const value = path.trim();
    if (value.length === 0) {
      validation = 'Enter an absolute directory path first.';
      return;
    }
    validation = null;
    await onOpenWorkspace(value);
  }
</script>

<main class="setup">
  <header class="setup-brand">
    <BrandMark size={34} />
    <div>
      <div class="wordmark">TruongCode</div>
      <div class="tagline">COPPER TIDE WORKBENCH</div>
    </div>
  </header>

  <section class="setup-card" aria-labelledby="setup-title">
    <div class="card-ruler" aria-hidden="true"></div>
    <p class="eyebrow setup-eyebrow">SETUP REQUIRED</p>
    <h1 id="setup-title">The workbench could not open the local runtime.</h1>
    <p class="setup-lede">
      TruongCode runs its provider calls and tools in a local Rust process. The host reported a
      startup problem — the window stays open so you can fix it here.
    </p>

    <pre class="setup-error" role="alert" aria-label="Startup error">{error || 'Unknown startup error.'}</pre>

    <div class="setup-retry-row">
      <button type="button" class="btn btn-primary" onclick={() => void onRetry()} disabled={busy}>
        {busy ? 'Retrying…' : 'Retry startup'}
      </button>
      <span class="retry-hint">
        Fix the config, workspace or API key named above, then retry. Nothing is lost by retrying.
      </span>
    </div>

    <div class="divider" role="separator">
      <span>OR OPEN ANOTHER PROJECT</span>
    </div>

    <form class="workspace-form" onsubmit={submit} novalidate>
      <label class="field-label" for="setup-workspace">Workspace path</label>
      <div class="workspace-row">
        <input
          id="setup-workspace"
          class="text-input"
          type="text"
          bind:value={path}
          placeholder="/absolute/path/to/project"
          spellcheck="false"
          autocomplete="off"
          autocapitalize="off"
          disabled={busy}
          aria-invalid={validation ? 'true' : undefined}
          aria-describedby="setup-workspace-hint"
        />
        <button type="submit" class="btn" disabled={busy}>
          Open workspace
        </button>
      </div>
      <p id="setup-workspace-hint" class="field-hint">
        An absolute directory path on this machine. Sessions, snapshots and agent files stay local
        to that folder.
      </p>
      {#if validation}
        <p class="field-error" role="alert">{validation}</p>
      {/if}
    </form>

    <ul class="setup-tips">
      <li>Missing provider credentials? Set the API key named in the error (environment or auth config) and retry.</li>
      <li>Bad workspace? Pick a directory that exists and is readable, then open it above.</li>
      <li>Model catalog problem? Check <code>config/models.toml</code> or your project config.</li>
    </ul>
  </section>

  <footer class="setup-foot">
    <span>TRUONGCODE · COPPER TIDE WORKBENCH</span>
    <span class="foot-dot" aria-hidden="true">◆</span>
    <span>IN-PROCESS RUNTIME · NO SIDECAR</span>
  </footer>
</main>

<style>
  .setup {
    position: relative;
    display: flex;
    flex-direction: column;
    align-items: center;
    height: 100%;
    overflow-y: auto;
    padding: clamp(20px, 4vh, 40px) clamp(18px, 4vw, 48px) 24px;
    background-color: var(--ink);
    background-image:
      linear-gradient(to right, var(--line-faint) 1px, transparent 1px),
      linear-gradient(to bottom, var(--line-faint) 1px, transparent 1px);
    background-size: 32px 32px;
  }

  .setup::before {
    content: '';
    position: absolute;
    inset: 0;
    pointer-events: none;
    background: radial-gradient(900px 480px at 50% 12%, rgba(255, 176, 102, 0.06), transparent 70%);
  }

  .setup-brand {
    position: relative;
    display: flex;
    align-items: center;
    gap: 11px;
    align-self: flex-start;
    margin-bottom: clamp(18px, 4vh, 40px);
  }

  .wordmark {
    font-size: 16px;
    font-weight: 660;
    letter-spacing: -0.015em;
    color: var(--text);
  }

  .tagline {
    margin-top: 2px;
    font-family: var(--font-mono);
    font-size: 8.5px;
    font-weight: 600;
    letter-spacing: 0.17em;
    color: var(--muted);
  }

  .setup-card {
    position: relative;
    width: min(680px, 100%);
    padding: clamp(22px, 4vw, 34px);
    border: 1px solid var(--line);
    border-radius: 8px;
    background: var(--panel);
    box-shadow: var(--shadow);
    animation: tc-rise 240ms ease both;
  }

  .card-ruler {
    position: absolute;
    top: 0;
    left: 28px;
    right: 28px;
    height: 5px;
    background-image: repeating-linear-gradient(
      to right,
      var(--line-strong) 0,
      var(--line-strong) 1px,
      transparent 1px,
      transparent 8px
    );
    background-size: 8px 5px;
    opacity: 0.7;
  }

  .setup-eyebrow {
    margin: 0 0 10px;
    color: var(--copper);
  }

  h1 {
    margin: 0;
    max-width: 24ch;
    font-size: clamp(1.5rem, 3vw, 1.95rem);
    font-weight: 650;
    line-height: 1.15;
    letter-spacing: -0.025em;
    color: var(--text);
  }

  .setup-lede {
    margin: 12px 0 18px;
    max-width: 58ch;
    color: var(--text-soft);
    font-size: 13.5px;
    line-height: 1.62;
  }

  .setup-error {
    margin: 0 0 16px;
    padding: 12px 14px;
    border: 1px solid var(--danger-line);
    border-left: 3px solid var(--danger);
    border-radius: 4px;
    background: var(--danger-dim);
    color: #ffd7d7;
    font-family: var(--font-mono);
    font-size: 11.5px;
    line-height: 1.62;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    max-height: 210px;
    overflow-y: auto;
  }

  .setup-retry-row {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 10px 14px;
    margin-bottom: 22px;
  }

  .retry-hint {
    flex: 1;
    min-width: 200px;
    color: var(--muted);
    font-size: 11.5px;
    line-height: 1.5;
  }

  .divider {
    display: flex;
    align-items: center;
    gap: 10px;
    margin: 0 0 14px;
    color: var(--muted-2);
    font-family: var(--font-mono);
    font-size: 9px;
    font-weight: 600;
    letter-spacing: 0.15em;
  }

  .divider::before,
  .divider::after {
    content: '';
    height: 1px;
    flex: 1;
    background: var(--line-soft);
  }

  .workspace-form {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .field-label {
    font-family: var(--font-mono);
    font-size: 9.5px;
    font-weight: 600;
    letter-spacing: 0.14em;
    text-transform: uppercase;
    color: var(--muted);
  }

  .workspace-row {
    display: flex;
    gap: 8px;
    align-items: stretch;
  }

  .text-input {
    flex: 1;
    min-width: 0;
    min-height: 34px;
    padding: 0 11px;
    border: 1px solid var(--line);
    border-radius: 4px;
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
  }

  .setup-tips {
    margin: 20px 0 0;
    padding: 14px 0 0 18px;
    border-top: 1px solid var(--line-soft);
    display: grid;
    gap: 6px;
    color: var(--muted);
    font-size: 11.5px;
    line-height: 1.55;
  }

  .setup-tips li::marker {
    color: var(--copper);
  }

  .setup-tips code {
    padding: 0.08em 0.34em;
    border: 1px solid var(--line-soft);
    border-radius: 3px;
    background: var(--inline-bg);
    color: var(--copper-soft);
    font-family: var(--font-mono);
    font-size: 0.9em;
  }

  .setup-foot {
    position: relative;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    margin-top: auto;
    padding-top: 22px;
    color: var(--muted-2);
    font-family: var(--font-mono);
    font-size: 8.5px;
    font-weight: 600;
    letter-spacing: 0.14em;
  }

  .foot-dot {
    color: var(--copper);
    font-size: 7px;
  }

  @media (max-width: 620px) {
    .workspace-row {
      flex-direction: column;
    }
  }
</style>
