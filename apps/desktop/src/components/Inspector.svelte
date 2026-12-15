<script lang="ts">
  import type { DiagnosticSeverity, LspDiagnostic, TodoItem, TodoStatus } from '../contract';
  import type { ToolStepView } from '../lib/ledger';
  import { countDiagnostics, todoProgress } from '../lib/ledger';
  import { formatDuration, summarizeToolCall } from '../lib/format';
  import DiffView from './DiffView.svelte';

  let {
    tool,
    todos,
    warnings,
    diagnostics,
    onClose,
  }: {
    tool: ToolStepView | null;
    todos: TodoItem[];
    warnings: string[];
    diagnostics: Record<string, LspDiagnostic[]>;
    onClose: () => void;
  } = $props();

  type InspectorTab = 'diff' | 'output' | 'arguments';

  let tab = $state<InspectorTab>('output');
  let trackedCallId: string | null = null;
  let trackedHadDiff = false;

  const hasDiff = $derived(
    tool !== null && tool.diff !== null && tool.diff.trim().length > 0,
  );
  const summary = $derived(tool ? summarizeToolCall(tool.name, tool.arguments) : '');
  const durationLabel = $derived(
    tool
      ? tool.durationMs !== null
        ? formatDuration(tool.durationMs)
        : tool.status === 'running'
          ? 'in flight'
          : '—'
      : '',
  );
  const diagnosticCounts = $derived(countDiagnostics(diagnostics));
  const diagnosticEntries = $derived(
    Object.entries(diagnostics).filter(([, list]) => list.length > 0),
  );
  const plan = $derived(todoProgress(todos));

  // Pick a sensible default tab for the selected step; switch to Diff as soon
  // as a running edit reports one, and never leave a stale Diff tab open.
  $effect(() => {
    const current = tool;
    if (!current) {
      trackedCallId = null;
      trackedHadDiff = false;
      return;
    }
    const diff = hasDiff;
    if (current.callId !== trackedCallId) {
      trackedCallId = current.callId;
      trackedHadDiff = diff;
      tab = diff ? 'diff' : 'output';
    } else if (diff && !trackedHadDiff) {
      trackedHadDiff = true;
      tab = 'diff';
    }
  });

  function statusLabel(status: ToolStepView['status']): string {
    switch (status) {
      case 'running':
        return 'RUNNING';
      case 'error':
        return 'FAILED';
      case 'completed':
        return 'COMPLETED';
    }
  }

  function severityGlyph(severity: DiagnosticSeverity): string {
    switch (severity) {
      case 'error':
        return '✕';
      case 'warning':
        return '▲';
      case 'information':
        return 'ℹ';
      case 'hint':
        return '◆';
    }
  }

  function todoGlyph(status: TodoStatus): string {
    switch (status) {
      case 'completed':
        return '✓';
      case 'in_progress':
        return '●';
      case 'pending':
        return '○';
      case 'cancelled':
        return '–';
    }
  }

  function todoStatusLabel(status: TodoStatus): string {
    switch (status) {
      case 'completed':
        return 'completed';
      case 'in_progress':
        return 'in progress';
      case 'pending':
        return 'pending';
      case 'cancelled':
        return 'cancelled';
    }
  }
</script>

<aside class="inspector" aria-label="Inspector">
  <header class="inspector-head">
    <div class="inspector-title">
      <span class="eyebrow">Inspector</span>
      <span class="inspector-sub">step · diff · plan</span>
    </div>
    <button
      type="button"
      class="close-btn"
      onclick={onClose}
      aria-label="Close inspector"
      title="Close inspector"
    >
      <span aria-hidden="true">✕</span>
    </button>
  </header>

  <div class="inspector-body">
    {#if tool}
      <section class="tool-section" aria-label="Selected step">
        <div class="tool-head">
          <div class="tool-title-row">
            <span class={`status-dot status-${tool.status}`} aria-hidden="true"></span>
            <h2 class="tool-name">{tool.name}</h2>
            <span class={`status-pill pill-${tool.status}`}>{statusLabel(tool.status)}</span>
            <span class="tool-duration" title="Receipt-to-completion duration">
              {durationLabel}
            </span>
          </div>
          {#if summary}
            <p class="tool-target" title={summary}>{summary}</p>
          {/if}
          <div class="call-id" title={tool.callId}>CALL {tool.callId}</div>
        </div>

        <div class="tabs" role="group" aria-label="Inspector view">
          {#if hasDiff}
            <button
              type="button"
              class="tab"
              class:active={tab === 'diff'}
              aria-pressed={tab === 'diff'}
              onclick={() => (tab = 'diff')}
            >
              Diff
            </button>
          {/if}
          <button
            type="button"
            class="tab"
            class:active={tab === 'output'}
            aria-pressed={tab === 'output'}
            onclick={() => (tab = 'output')}
          >
            Output
          </button>
          <button
            type="button"
            class="tab"
            class:active={tab === 'arguments'}
            aria-pressed={tab === 'arguments'}
            onclick={() => (tab = 'arguments')}
          >
            Arguments
          </button>
          {#if tool.truncated}
            <span class="trunc-flag">truncated</span>
          {/if}
        </div>

        {#if tab === 'diff' && hasDiff && tool.diff}
          <div class="panel">
            <DiffView diff={tool.diff} />
          </div>
        {:else if tab === 'arguments'}
          <div class="panel">
            <pre class="code-panel">{tool.argumentsText}</pre>
          </div>
        {:else}
          <div class="panel">
            {#if tool.status === 'running'}
              {#if tool.progress.length > 0}
                <div class="output-state">
                  <span class="spinner" aria-hidden="true"></span>
                  Running — live output
                </div>
                <pre class="code-panel">{tool.progress}</pre>
              {:else}
                <div class="output-state">
                  <span class="spinner" aria-hidden="true"></span>
                  Running — waiting for output…
                </div>
              {/if}
            {:else if tool.output.length > 0}
              {#if tool.isError}
                <div class="output-state error">Tool reported an error</div>
              {/if}
              <pre class="code-panel" class:error-panel={tool.isError}>{tool.output}</pre>
              {#if tool.truncated}
                <p class="panel-note">
                  The runtime truncated this output before handing it to the ledger.
                </p>
              {/if}
            {:else}
              <div class="output-state">No output recorded for this step.</div>
            {/if}
          </div>
        {/if}
      </section>
    {:else}
      <div class="inspector-placeholder">
        <span class="placeholder-glyph" aria-hidden="true">◂</span>
        <p>
          Select a step in the tool timeline to inspect its output, arguments and side-by-side
          diff.
        </p>
      </div>
    {/if}

    {#if todos.length > 0}
      <section class="side-section" aria-labelledby="plan-title">
        <div class="side-head">
          <h3 id="plan-title" class="eyebrow">Working plan</h3>
          <span class="side-count">{plan.done}/{plan.total} done</span>
        </div>
        <ul class="todo-list">
          {#each todos as todo (todo.id)}
            <li class={`todo todo-${todo.status}`}>
              <span class="todo-glyph" aria-hidden="true">{todoGlyph(todo.status)}</span>
              <span class="todo-text">{todo.content}</span>
              <span class="sr-only">{todoStatusLabel(todo.status)}</span>
            </li>
          {/each}
        </ul>
      </section>
    {/if}

    {#if diagnosticEntries.length > 0}
      <section class="side-section" aria-labelledby="diag-title">
        <div class="side-head">
          <h3 id="diag-title" class="eyebrow">Diagnostics</h3>
          <span class="side-count">
            {diagnosticCounts.total}
            {diagnosticCounts.total === 1 ? 'issue' : 'issues'}
          </span>
        </div>
        <div class="diag-list">
          {#each diagnosticEntries as [path, list] (path)}
            <div class="diag-path" title={path}>{path}</div>
            <ul class="diag-items">
              {#each list as diagnostic, index (`${path}:${index}`)}
                <li class={`diag diag-${diagnostic.severity}`}>
                  <span class="diag-glyph" aria-hidden="true">{severityGlyph(diagnostic.severity)}</span>
                  <span class="diag-text">
                    <span class="diag-msg">{diagnostic.message}</span>
                    <span class="diag-loc">
                      line {diagnostic.line}, col {diagnostic.column}{#if diagnostic.source}
                        · {diagnostic.source}{/if}{#if diagnostic.code} · {diagnostic.code}{/if}
                    </span>
                  </span>
                </li>
              {/each}
            </ul>
          {/each}
        </div>
      </section>
    {/if}

    {#if warnings.length > 0}
      <section class="side-section" aria-labelledby="warn-title">
        <div class="side-head">
          <h3 id="warn-title" class="eyebrow">Workspace warnings</h3>
          <span class="side-count">{warnings.length}</span>
        </div>
        <ul class="warning-list">
          {#each warnings as warning, index (index)}
            <li class="warning">
              <span class="warn-glyph" aria-hidden="true">▲</span>
              <span>{warning}</span>
            </li>
          {/each}
        </ul>
      </section>
    {/if}

    {#if !tool && todos.length === 0 && warnings.length === 0 && diagnosticEntries.length === 0}
      <p class="inspector-empty-foot">
        Plan steps, diagnostics and workspace warnings appear here as the runtime reports them.
      </p>
    {/if}
  </div>
</aside>

<style>
  .inspector {
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    height: 100%;
    overflow: hidden;
    border-left: 1px solid var(--line);
    background: var(--panel);
  }

  .inspector-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 13px 12px 11px 14px;
    border-bottom: 1px solid var(--line);
    background: var(--panel);
  }

  .inspector-title {
    display: flex;
    align-items: baseline;
    gap: 8px;
    min-width: 0;
  }

  .inspector-title .eyebrow {
    color: var(--text-soft);
  }

  .inspector-sub {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--font-mono);
    font-size: 8px;
    letter-spacing: 0.06em;
    color: var(--muted-2);
  }

  .close-btn {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 26px;
    height: 26px;
    flex: none;
    padding: 0;
    border: 1px solid transparent;
    border-radius: 4px;
    background: transparent;
    color: var(--muted);
    font-family: var(--font-mono);
    font-size: 10px;
    cursor: pointer;
    transition:
      color 110ms ease,
      border-color 110ms ease,
      background-color 110ms ease;
  }

  .close-btn:hover {
    border-color: var(--line);
    background: var(--panel-raised);
    color: var(--copper);
  }

  .inspector-body {
    display: flex;
    flex-direction: column;
    gap: 16px;
    flex: 1;
    min-height: 0;
    padding: 12px 12px 22px;
    overflow-y: auto;
    overscroll-behavior: contain;
  }

  .tool-section {
    min-width: 0;
  }

  .tool-title-row {
    display: flex;
    align-items: center;
    gap: 7px;
    min-width: 0;
  }

  .status-dot {
    width: 7px;
    height: 7px;
    flex: none;
    border-radius: 50%;
  }

  .status-running {
    background: var(--copper);
    animation: tc-pulse 1.1s ease-in-out infinite;
  }

  .status-completed {
    background: var(--success);
  }

  .status-error {
    background: var(--danger);
  }

  .tool-name {
    margin: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--font-mono);
    font-size: 14px;
    font-weight: 650;
    letter-spacing: 0.01em;
    color: var(--text);
  }

  .status-pill {
    flex: none;
    padding: 1px 5px;
    border: 1px solid var(--line);
    border-radius: 2px;
    font-family: var(--font-mono);
    font-size: 7.5px;
    font-weight: 600;
    letter-spacing: 0.1em;
    line-height: 1.5;
  }

  .pill-completed {
    border-color: var(--mint-line);
    background: var(--mint-dim);
    color: var(--success);
  }

  .pill-running {
    border-color: var(--copper-line);
    background: var(--copper-dim);
    color: var(--copper-soft);
  }

  .pill-error {
    border-color: var(--danger-line);
    background: var(--danger-dim);
    color: var(--danger);
  }

  .tool-duration {
    margin-left: auto;
    flex: none;
    font-family: var(--font-mono);
    font-size: 9.5px;
    font-variant-numeric: tabular-nums;
    color: var(--muted);
  }

  .tool-target {
    margin: 7px 0 0;
    color: var(--text-soft);
    font-family: var(--font-mono);
    font-size: 11px;
    line-height: 1.5;
    overflow-wrap: anywhere;
  }

  .call-id {
    margin-top: 5px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--font-mono);
    font-size: 8.5px;
    letter-spacing: 0.04em;
    color: var(--muted-2);
  }

  .tabs {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 2px;
    margin: 12px 0 8px;
    padding-bottom: 6px;
    border-bottom: 1px solid var(--line-soft);
  }

  .tab {
    padding: 4px 8px;
    border: 1px solid transparent;
    border-radius: 3px;
    background: transparent;
    color: var(--muted);
    font-family: var(--font-mono);
    font-size: 9px;
    font-weight: 600;
    letter-spacing: 0.1em;
    text-transform: uppercase;
    cursor: pointer;
    transition:
      color 110ms ease,
      background-color 110ms ease,
      border-color 110ms ease;
  }

  .tab:hover {
    color: var(--text);
  }

  .tab.active {
    border-color: var(--copper-line);
    background: var(--copper-dim);
    color: var(--copper-soft);
  }

  .trunc-flag {
    margin-left: auto;
    padding: 1px 4px;
    border: 1px solid rgba(232, 194, 122, 0.32);
    border-radius: 2px;
    color: var(--warning);
    font-family: var(--font-mono);
    font-size: 8px;
    letter-spacing: 0.06em;
  }

  .panel {
    min-width: 0;
  }

  .code-panel {
    margin: 0;
    max-height: 340px;
    padding: 10px 11px;
    overflow: auto;
    border: 1px solid var(--line);
    border-radius: 6px;
    background: var(--code-bg);
    color: var(--text-soft);
    font-family: var(--font-mono);
    font-size: 10.5px;
    line-height: 1.62;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }

  .code-panel.error-panel {
    border-color: var(--danger-line);
    color: #ffd2d2;
  }

  .output-state {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-bottom: 7px;
    color: var(--muted);
    font-family: var(--font-mono);
    font-size: 9.5px;
    letter-spacing: 0.03em;
  }

  .output-state.error {
    color: var(--danger);
  }

  .panel-note {
    margin: 6px 0 0;
    color: var(--muted);
    font-size: 10.5px;
    line-height: 1.5;
  }

  .inspector-placeholder {
    display: flex;
    align-items: flex-start;
    gap: 9px;
    padding: 11px 12px;
    border: 1px dashed var(--line);
    border-radius: 6px;
    background: rgba(19, 25, 34, 0.55);
    color: var(--muted);
    font-size: 11.5px;
    line-height: 1.55;
  }

  .inspector-placeholder p {
    margin: 0;
  }

  .placeholder-glyph {
    flex: none;
    margin-top: 1px;
    color: var(--copper);
    font-family: var(--font-mono);
    font-size: 11px;
  }

  .side-section {
    min-width: 0;
    padding-top: 13px;
    border-top: 1px solid var(--line-soft);
  }

  .side-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    margin-bottom: 7px;
  }

  .side-head h3 {
    margin: 0;
    color: var(--text-soft);
  }

  .side-count {
    font-family: var(--font-mono);
    font-size: 8.5px;
    color: var(--muted-2);
    font-variant-numeric: tabular-nums;
  }

  .todo-list {
    display: flex;
    flex-direction: column;
    gap: 5px;
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .todo {
    display: flex;
    align-items: flex-start;
    gap: 7px;
    color: var(--text-soft);
    font-size: 11.5px;
    line-height: 1.45;
  }

  .todo-glyph {
    flex: none;
    width: 12px;
    margin-top: 1px;
    font-family: var(--font-mono);
    font-size: 10px;
    text-align: center;
  }

  .todo-completed .todo-glyph {
    color: var(--success);
  }

  .todo-completed .todo-text {
    color: var(--muted);
  }

  .todo-in_progress .todo-glyph {
    color: var(--copper);
  }

  .todo-in_progress .todo-text {
    color: var(--text);
    font-weight: 550;
  }

  .todo-pending .todo-glyph {
    color: var(--muted);
  }

  .todo-pending .todo-text {
    color: var(--text-soft);
  }

  .todo-cancelled .todo-glyph {
    color: var(--muted-2);
  }

  .todo-cancelled .todo-text {
    color: var(--muted-2);
    text-decoration: line-through;
  }

  .todo-text {
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .diag-path {
    margin: 6px 0 4px;
    overflow-wrap: anywhere;
    color: var(--muted);
    font-family: var(--font-mono);
    font-size: 9px;
    line-height: 1.4;
  }

  .diag-path:first-child {
    margin-top: 0;
  }

  .diag-items {
    display: flex;
    flex-direction: column;
    gap: 5px;
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .diag {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    padding: 5px 7px;
    border-left: 2px solid var(--line-strong);
    border-radius: 0 3px 3px 0;
    background: rgba(16, 22, 31, 0.62);
  }

  .diag-error {
    border-left-color: var(--danger);
  }

  .diag-warning {
    border-left-color: var(--warning);
  }

  .diag-information {
    border-left-color: var(--mint);
  }

  .diag-hint {
    border-left-color: var(--muted);
  }

  .diag-glyph {
    flex: none;
    width: 12px;
    margin-top: 2px;
    font-family: var(--font-mono);
    font-size: 9px;
    text-align: center;
    color: var(--muted);
  }

  .diag-error .diag-glyph {
    color: var(--danger);
  }

  .diag-warning .diag-glyph {
    color: var(--warning);
  }

  .diag-information .diag-glyph {
    color: var(--mint);
  }

  .diag-text {
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 3px;
  }

  .diag-msg {
    color: var(--text-soft);
    font-size: 11px;
    line-height: 1.45;
    overflow-wrap: anywhere;
  }

  .diag-loc {
    color: var(--muted-2);
    font-family: var(--font-mono);
    font-size: 8.5px;
    line-height: 1.4;
  }

  .warning-list {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .warning {
    display: flex;
    align-items: flex-start;
    gap: 7px;
    color: var(--text-soft);
    font-size: 11.5px;
    line-height: 1.5;
    overflow-wrap: anywhere;
  }

  .warn-glyph {
    flex: none;
    margin-top: 3px;
    color: var(--warning);
    font-size: 8px;
  }

  .inspector-empty-foot {
    margin: 0;
    color: var(--muted-2);
    font-size: 10.5px;
    line-height: 1.55;
  }
</style>
