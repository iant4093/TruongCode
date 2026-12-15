<script lang="ts">
  import { onMount } from 'svelte';
  import BrandMark from './BrandMark.svelte';
  import { formatRelativeTime, modeLabel, pluralize, shortModelName } from '../lib/format';
  import { layoutSessions, sessionTitle } from '../lib/sessions';
  import { versionLabel } from '../lib/update';
  import type { WorkbenchState } from '../lib/workbench';

  let {
    workbench,
    pendingSessionId = null,
    appVersion = null,
    onNewSession,
    onSelectSession,
    onOpenWorkspace,
    onOpenUpdates,
    onSelectModel,
  }: {
    workbench: WorkbenchState;
    pendingSessionId?: string | null;
    appVersion?: string | null;
    onNewSession: () => void;
    onSelectSession: (sessionId: string) => void;
    onOpenWorkspace: () => void;
    onOpenUpdates: () => void;
    onSelectModel: (modelId: string) => void;
  } = $props();

  // Relative timestamps tick without re-rendering on every event.
  let now = $state(Date.now());
  onMount(() => {
    const timer = setInterval(() => {
      now = Date.now();
    }, 30_000);
    return () => clearInterval(timer);
  });

  const rows = $derived(layoutSessions(workbench.sessions));
  const activeId = $derived(workbench.activeSessionId);
  const pending = $derived(pendingSessionId !== null);
  const versionText = $derived(versionLabel(appVersion));
  const shortcutHint =
    typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent) ? '⌘N' : 'Ctrl N';

  const modelOptions = $derived.by(() => {
    const options = workbench.models.map((model) => ({ id: model.id, provider: model.provider }));
    if (workbench.modelId && !options.some((option) => option.id === workbench.modelId)) {
      options.unshift({ id: workbench.modelId, provider: '' });
    }
    return options;
  });
</script>

<aside class="rail" aria-label="Workspace and sessions">
  <header class="brand">
    <BrandMark size={32} />
    <div class="brand-text">
      <span class="wordmark">TruongCode</span>
      <span class="tagline">COPPER TIDE WORKBENCH</span>
    </div>
  </header>

  <div class="rail-ruler" aria-hidden="true"></div>

  <section class="workspace" aria-labelledby="rail-workspace-label">
    <div class="section-head">
      <span id="rail-workspace-label" class="eyebrow">Workspace</span>
    </div>
    <button
      type="button"
      class="workspace-button"
      onclick={onOpenWorkspace}
      disabled={pending}
      title="Open another workspace"
      aria-label={`Change workspace. Current workspace: ${workbench.workspacePath || 'none'}`}
    >
      <span class="workspace-caret" aria-hidden="true">▸</span>
      <span class="workspace-path">{workbench.workspacePath || 'No workspace'}</span>
      <span class="workspace-edit" aria-hidden="true">edit</span>
    </button>
  </section>

  <button type="button" class="new-session" onclick={onNewSession} disabled={pending}>
    <span class="plus" aria-hidden="true">+</span>
    <span>New session</span>
    <span class="new-hint" aria-hidden="true">{shortcutHint}</span>
  </button>

  <section class="sessions" aria-labelledby="rail-sessions-label">
    <div class="section-head">
      <span id="rail-sessions-label" class="eyebrow">Sessions</span>
      <span class="count-badge" aria-label={`${rows.length} sessions`}>{rows.length}</span>
    </div>
    {#if rows.length === 0}
      <p class="rail-empty">No threads yet. Send a prompt to open the first one.</p>
    {:else}
      <nav class="session-list" aria-label="Session history">
        {#each rows as row (row.session.id)}
          {@const active = row.session.id === activeId}
          {@const loading = row.session.id === pendingSessionId}
          <button
            type="button"
            class="session-row"
            class:active
            class:child={row.isChild}
            class:loading
            aria-current={active ? 'true' : undefined}
            onclick={() => onSelectSession(row.session.id)}
            title={sessionTitle(row.session)}
          >
            <span class="session-mark" aria-hidden="true">
              {row.isChild ? '↳' : active ? '▸' : '·'}
            </span>
            <span class="session-main">
              <span class="session-title-row">
                {#if row.isChild}
                  <span class="child-badge">SUBAGENT</span>
                {/if}
                <span class="session-title">{sessionTitle(row.session)}</span>
              </span>
              <span class="session-meta">
                <span class={`mode-badge mode-${row.session.mode}`}>
                  {modeLabel(row.session.mode).toUpperCase()}
                </span>
                <span class="meta-model" title={row.session.model_id}>
                  {shortModelName(row.session.model_id)}
                </span>
                <span class="meta-time">
                  {loading ? 'opening…' : formatRelativeTime(row.session.updated_at, now)}
                </span>
              </span>
            </span>
          </button>
        {/each}
      </nav>
    {/if}
  </section>

  <footer class="rail-foot">
    <div class="model-block">
      <label class="eyebrow" for="rail-model">Model</label>
      <div class="select-wrap">
        <select
          id="rail-model"
          class="model-select"
          value={workbench.modelId}
          onchange={(event) => onSelectModel(event.currentTarget.value)}
          disabled={modelOptions.length === 0 || pending}
          title={workbench.modelId}
        >
          {#each modelOptions as option (option.id)}
            <option value={option.id}>{option.id}</option>
          {/each}
        </select>
        <span class="select-caret" aria-hidden="true">▾</span>
      </div>
    </div>

    <div class="connection" class:busy={workbench.busy} role="status">
      <span class="conn-dot" class:live={workbench.busy} aria-hidden="true"></span>
      <span class="conn-label">{workbench.busy ? 'Turn in flight' : 'Runtime connected'}</span>
      {#if workbench.warnings.length > 0}
        <span class="conn-warn" title={workbench.warnings.join('\n')}>
          {pluralize(workbench.warnings.length, 'warning')}
        </span>
      {/if}
    </div>
    <button
      type="button"
      id="rail-updates"
      class="updates-button"
      onclick={onOpenUpdates}
      aria-haspopup="dialog"
      aria-label={versionText ? `Updates, installed version ${versionText}` : 'Updates'}
      title="Check for signed TruongCode updates"
    >
      <span class="updates-glyph" aria-hidden="true">↻</span>
      <span class="updates-label">Updates</span>
      {#if versionText}
        <span class="updates-sep" aria-hidden="true">·</span>
        <span class="updates-version">{versionText}</span>
      {/if}
    </button>
    <div class="foot-sign" aria-hidden="true">LOCAL RUNTIME · NO SIDECAR</div>
  </footer>
</aside>

<style>
  .rail {
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    height: 100%;
    padding: 16px 12px 12px;
    overflow: hidden;
    border-right: 1px solid var(--line);
    background: var(--panel);
  }

  .brand {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 0 2px;
  }

  .brand-text {
    display: flex;
    flex-direction: column;
    gap: 3px;
    min-width: 0;
  }

  .wordmark {
    font-size: 15.5px;
    font-weight: 660;
    letter-spacing: -0.02em;
    line-height: 1.1;
    color: var(--text);
  }

  .tagline {
    font-family: var(--font-mono);
    font-size: 8px;
    font-weight: 600;
    letter-spacing: 0.16em;
    line-height: 1.2;
    color: var(--muted);
    white-space: nowrap;
  }

  .rail-ruler {
    height: 6px;
    margin: 14px 0 12px;
    background-image: repeating-linear-gradient(
      to right,
      var(--line-strong) 0,
      var(--line-strong) 1px,
      transparent 1px,
      transparent 8px
    );
    background-size: 8px 4px;
    background-repeat: repeat-x;
    background-position: left top;
    opacity: 0.62;
  }

  .section-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    margin-bottom: 6px;
    padding: 0 2px;
  }

  .workspace {
    margin-bottom: 10px;
  }

  .workspace-button {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    width: 100%;
    padding: 7px 8px;
    border: 1px solid var(--line);
    border-radius: 5px;
    background: var(--ink);
    color: var(--text-soft);
    text-align: left;
    cursor: pointer;
    transition:
      border-color 120ms ease,
      background-color 120ms ease;
  }

  .workspace-button:hover:not(:disabled) {
    border-color: var(--copper-line);
    background: var(--panel-soft);
  }

  .workspace-button:disabled {
    opacity: 0.55;
    cursor: default;
  }

  .workspace-caret {
    flex: none;
    margin-top: 1px;
    color: var(--copper);
    font-family: var(--font-mono);
    font-size: 10px;
    line-height: 1.5;
  }

  .workspace-path {
    flex: 1;
    min-width: 0;
    display: -webkit-box;
    line-clamp: 2;
    -webkit-line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
    overflow-wrap: anywhere;
    font-family: var(--font-mono);
    font-size: 10px;
    line-height: 1.5;
    color: var(--text-soft);
  }

  .workspace-edit {
    flex: none;
    margin-top: 1px;
    font-family: var(--font-mono);
    font-size: 8px;
    font-weight: 600;
    letter-spacing: 0.1em;
    text-transform: uppercase;
    line-height: 1.7;
    color: var(--muted-2);
  }

  .workspace-button:hover:not(:disabled) .workspace-edit {
    color: var(--copper);
  }

  .new-session {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    padding: 8px 10px;
    margin-bottom: 14px;
    border: 1px dashed var(--line-strong);
    border-radius: 5px;
    background: transparent;
    color: var(--text-soft);
    font-size: 12px;
    font-weight: 600;
    text-align: left;
    cursor: pointer;
    transition:
      border-color 120ms ease,
      background-color 120ms ease,
      color 120ms ease;
  }

  .new-session:hover:not(:disabled) {
    border-color: var(--copper-line);
    background: var(--copper-dim);
    color: var(--copper-soft);
  }

  .new-session:disabled {
    opacity: 0.45;
    cursor: default;
  }

  .plus {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 16px;
    height: 16px;
    border: 1px solid currentColor;
    border-radius: 3px;
    font-family: var(--font-mono);
    font-size: 12px;
    line-height: 1;
    color: var(--copper);
  }

  .new-hint {
    margin-left: auto;
    font-family: var(--font-mono);
    font-size: 8.5px;
    font-weight: 500;
    letter-spacing: 0.05em;
    color: var(--muted-2);
  }

  .sessions {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-height: 0;
  }

  .count-badge {
    min-width: 18px;
    padding: 1px 5px;
    border: 1px solid var(--line);
    border-radius: 8px;
    color: var(--muted);
    font-family: var(--font-mono);
    font-size: 8.5px;
    font-variant-numeric: tabular-nums;
    text-align: center;
    line-height: 1.4;
  }

  .rail-empty {
    margin: 6px 2px;
    color: var(--muted);
    font-size: 11.5px;
    line-height: 1.55;
  }

  .session-list {
    display: flex;
    flex-direction: column;
    gap: 2px;
    flex: 1;
    min-height: 0;
    margin: 0 -4px;
    padding: 0 4px 6px;
    overflow-y: auto;
    overscroll-behavior: contain;
  }

  .session-row {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    width: 100%;
    padding: 7px 7px 7px 5px;
    border: 1px solid transparent;
    border-radius: 5px;
    background: transparent;
    color: var(--text-soft);
    text-align: left;
    cursor: pointer;
    transition:
      background-color 110ms ease,
      border-color 110ms ease;
  }

  .session-row:hover {
    background: var(--panel-raised);
  }

  .session-row.active {
    border-color: var(--line);
    background: var(--panel-raised);
    box-shadow: inset 2px 0 0 var(--copper);
  }

  .session-row.child {
    margin-left: 12px;
    width: calc(100% - 12px);
  }

  .session-row.loading {
    cursor: progress;
  }

  .session-row.loading .session-title {
    opacity: 0.65;
  }

  .session-mark {
    flex: none;
    width: 12px;
    margin-top: 1px;
    font-family: var(--font-mono);
    font-size: 10px;
    line-height: 1.5;
    text-align: center;
    color: var(--muted-2);
  }

  .session-row.active .session-mark {
    color: var(--copper);
  }

  .session-row.child .session-mark {
    color: var(--mint);
  }

  .session-main {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
    flex: 1;
  }

  .session-title-row {
    display: flex;
    align-items: center;
    gap: 5px;
    min-width: 0;
  }

  .session-title {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 12px;
    font-weight: 600;
    line-height: 1.35;
    color: var(--text-soft);
  }

  .session-row:hover .session-title,
  .session-row.active .session-title {
    color: var(--text);
  }

  .session-row.child .session-title {
    font-size: 11.5px;
    font-weight: 550;
    color: var(--text-soft);
  }

  .child-badge {
    flex: none;
    padding: 0 3px;
    border: 1px solid var(--mint-line);
    border-radius: 2px;
    color: var(--mint);
    font-family: var(--font-mono);
    font-size: 7px;
    font-weight: 600;
    letter-spacing: 0.08em;
    line-height: 1.5;
  }

  .session-meta {
    display: flex;
    align-items: center;
    gap: 5px;
    min-width: 0;
    font-family: var(--font-mono);
    font-size: 9px;
    line-height: 1.4;
    color: var(--muted);
  }

  .mode-badge {
    flex: none;
    padding: 1px 4px;
    border-radius: 2px;
    border: 1px solid transparent;
    font-size: 8px;
    font-weight: 600;
    letter-spacing: 0.08em;
  }

  .mode-build {
    border-color: var(--copper-line);
    background: var(--copper-dim);
    color: var(--copper-soft);
  }

  .mode-plan {
    border-color: var(--mint-line);
    background: var(--mint-dim);
    color: var(--mint);
  }

  .mode-explore {
    border-color: var(--line-strong);
    background: var(--panel-soft);
    color: var(--muted);
  }

  .meta-model {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--muted);
  }

  .meta-time {
    flex: none;
    margin-left: auto;
    color: var(--muted-2);
    white-space: nowrap;
  }

  .rail-foot {
    display: flex;
    flex-direction: column;
    gap: 7px;
    margin-top: 8px;
    padding-top: 10px;
    border-top: 1px solid var(--line);
  }

  .model-block {
    display: flex;
    flex-direction: column;
    gap: 5px;
  }

  .select-wrap {
    position: relative;
    display: flex;
    align-items: center;
  }

  .model-select {
    width: 100%;
    min-height: 30px;
    padding: 0 26px 0 8px;
    appearance: none;
    -webkit-appearance: none;
    border: 1px solid var(--line);
    border-radius: 4px;
    background: var(--ink);
    color: var(--text-soft);
    font-family: var(--font-mono);
    font-size: 10.5px;
    line-height: 1.4;
    text-overflow: ellipsis;
    cursor: pointer;
    transition: border-color 120ms ease;
  }

  .model-select:hover:not(:disabled) {
    border-color: var(--line-strong);
  }

  .model-select:disabled {
    opacity: 0.5;
    cursor: default;
  }

  .select-caret {
    position: absolute;
    right: 8px;
    pointer-events: none;
    color: var(--copper);
    font-size: 10px;
    line-height: 1;
  }

  .connection {
    display: flex;
    align-items: center;
    gap: 6px;
    font-family: var(--font-mono);
    font-size: 9px;
    letter-spacing: 0.04em;
    color: var(--muted);
  }

  .conn-dot {
    width: 6px;
    height: 6px;
    flex: none;
    border-radius: 50%;
    background: var(--success);
    box-shadow: 0 0 0 2px var(--success-dim);
  }

  .conn-dot.live {
    background: var(--copper);
    box-shadow: 0 0 0 2px var(--copper-dim);
    animation: tc-pulse 1.2s ease-in-out infinite;
  }

  .conn-label {
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .conn-warn {
    margin-left: auto;
    color: var(--warning);
    white-space: nowrap;
  }

  .updates-button {
    display: flex;
    align-items: center;
    gap: 6px;
    width: 100%;
    min-height: 27px;
    padding: 4px 6px;
    border: 1px solid transparent;
    border-radius: 4px;
    background: transparent;
    color: var(--muted);
    font-family: var(--font-mono);
    font-size: 9px;
    letter-spacing: 0.04em;
    text-align: left;
    cursor: pointer;
    transition:
      border-color 120ms ease,
      background-color 120ms ease,
      color 120ms ease;
  }

  .updates-button:hover {
    border-color: var(--line);
    background: var(--panel-raised);
    color: var(--text-soft);
  }

  .updates-glyph {
    color: var(--copper);
    font-size: 11px;
    line-height: 1;
  }

  .updates-label {
    font-weight: 600;
    letter-spacing: 0.06em;
  }

  .updates-sep {
    color: var(--line-strong);
  }

  .updates-version {
    margin-left: auto;
    color: var(--muted-2);
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }

  .updates-button:hover .updates-version {
    color: var(--copper-soft);
  }

  .foot-sign {
    padding-top: 1px;
    font-family: var(--font-mono);
    font-size: 7.5px;
    font-weight: 600;
    letter-spacing: 0.16em;
    color: var(--muted-2);
  }

  @media (max-width: 1259px) {
    .rail {
      padding-left: 10px;
      padding-right: 10px;
    }
  }
</style>
