<script lang="ts">
  import { onMount } from 'svelte';
  import { bootstrap, type WorkspaceSnapshot } from './contract';

  // Minimal T3.1 placeholder: proves the Tauri host + in-process runtime bridge
  // answer `bootstrap`. T3.2 replaces this component with the real workbench.
  let snapshot = $state<WorkspaceSnapshot | null>(null);
  let error = $state<string | null>(null);
  let loading = $state(true);

  onMount(async () => {
    try {
      snapshot = await bootstrap();
    } catch (reason) {
      error = reason instanceof Error ? reason.message : String(reason);
    } finally {
      loading = false;
    }
  });
</script>

<main>
  <header>
    <p class="eyebrow">TruongCode</p>
    <h1>Desktop shell</h1>
    <p class="lede">
      Tauri 2 host with the in-process Rust runtime. The full workbench interface lands in T3.2.
    </p>
  </header>

  <section class="status" aria-live="polite">
    {#if loading}
      <p class="muted">Starting the local runtime…</p>
    {:else if error}
      <p class="label">Runtime unavailable</p>
      <p class="error">{error}</p>
    {:else if snapshot}
      <p class="label">Runtime ready</p>
      <dl>
        <div>
          <dt>Workspace</dt>
          <dd>{snapshot.workspace_path}</dd>
        </div>
        <div>
          <dt>Model</dt>
          <dd>{snapshot.model_id}</dd>
        </div>
        <div>
          <dt>Mode</dt>
          <dd>{snapshot.mode}</dd>
        </div>
        <div>
          <dt>Sessions</dt>
          <dd>{snapshot.sessions.length}</dd>
        </div>
      </dl>
      {#if snapshot.warnings.length > 0}
        <ul class="warnings">
          {#each snapshot.warnings as warning}
            <li>{warning}</li>
          {/each}
        </ul>
      {/if}
    {/if}
  </section>
</main>

<style>
  :global(html),
  :global(body) {
    margin: 0;
    min-height: 100%;
    background: #f4f2ec;
    color: #1d1f24;
    font-family:
      'Avenir Next',
      'Segoe UI',
      system-ui,
      -apple-system,
      sans-serif;
  }

  main {
    max-width: 52rem;
    margin: 0 auto;
    padding: 4.5rem 2rem 3rem;
    display: grid;
    gap: 2rem;
  }

  .eyebrow {
    margin: 0 0 0.5rem;
    font-size: 0.78rem;
    font-weight: 700;
    letter-spacing: 0.16em;
    text-transform: uppercase;
    color: #8a5a2b;
  }

  h1 {
    margin: 0;
    font-size: clamp(2.2rem, 5vw, 3.4rem);
    letter-spacing: -0.03em;
    line-height: 1.05;
  }

  .lede {
    margin: 0.9rem 0 0;
    max-width: 38rem;
    font-size: 1.05rem;
    line-height: 1.55;
    color: #4c4f58;
  }

  .status {
    border: 1px solid #d9d4c7;
    border-radius: 14px;
    background: #fbfaf7;
    padding: 1.4rem 1.6rem;
    box-shadow: 0 10px 30px rgb(29 31 36 / 6%);
  }

  .label {
    margin: 0 0 0.9rem;
    font-size: 0.78rem;
    font-weight: 700;
    letter-spacing: 0.12em;
    text-transform: uppercase;
    color: #56604f;
  }

  .muted {
    margin: 0;
    color: #6a6d76;
  }

  .error {
    margin: 0;
    white-space: pre-wrap;
    line-height: 1.5;
    color: #9c2f22;
  }

  dl {
    margin: 0;
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(12rem, 1fr));
    gap: 0.9rem 1.4rem;
  }

  dl div {
    min-width: 0;
  }

  dt {
    font-size: 0.74rem;
    letter-spacing: 0.08em;
    text-transform: uppercase;
    color: #777a82;
    margin-bottom: 0.2rem;
  }

  dd {
    margin: 0;
    overflow-wrap: anywhere;
    font-family: 'SF Mono', 'Cascadia Mono', 'Menlo', monospace;
    font-size: 0.9rem;
  }

  .warnings {
    margin: 1rem 0 0;
    padding-left: 1.1rem;
    color: #8a5a2b;
    font-size: 0.9rem;
    line-height: 1.5;
  }
</style>
