<script lang="ts">
  import type { ToolStepView } from '../lib/ledger';
  import { formatDuration, summarizeToolCall } from '../lib/format';

  let {
    tools,
    selectedCallId,
    onSelectTool,
  }: {
    tools: ToolStepView[];
    selectedCallId: string | null;
    onSelectTool: (callId: string) => void;
  } = $props();

  const PREVIEW_LINES = 8;
  const PREVIEW_CHARS = 720;

  let expanded = $state<Record<string, boolean>>({});

  function previewFor(output: string): { text: string; truncated: boolean } {
    if (output.length === 0) {
      return { text: '', truncated: false };
    }
    const lines = output.split('\n');
    if (lines.length <= PREVIEW_LINES && output.length <= PREVIEW_CHARS) {
      return { text: output, truncated: false };
    }
    const joined = lines.slice(0, PREVIEW_LINES).join('\n');
    const text = joined.length > PREVIEW_CHARS ? `${joined.slice(0, PREVIEW_CHARS - 1)}…` : joined;
    return { text, truncated: true };
  }

  function togglePreview(callId: string, open: boolean) {
    expanded = { ...expanded, [callId]: !open };
  }

  const runningCount = $derived(tools.filter((tool) => tool.status === 'running').length);
</script>

<section class="timeline" aria-label="Tool timeline">
  <div class="timeline-head">
    <span class="eyebrow">Tool timeline</span>
    <span class="timeline-count">
      {tools.length} {tools.length === 1 ? 'call' : 'calls'}{#if runningCount > 0}
        <span class="running-count">· {runningCount} running</span>{/if}
    </span>
  </div>

  <ol class="steps">
    {#each tools as tool (tool.callId)}
      {@const summary = summarizeToolCall(tool.name, tool.arguments)}
      {@const selected = selectedCallId === tool.callId}
      {@const previewOpen = expanded[tool.callId] === true}
      {@const preview = previewFor(tool.output)}
      {@const hasPreview =
        tool.output.length > 0 || tool.progress.length > 0 || tool.isError || tool.truncated}
      <li class="step" class:selected class:error={tool.status === 'error'}>
        <div class="step-row">
          <button
            type="button"
            class="step-main"
            aria-pressed={selected}
            onclick={() => onSelectTool(tool.callId)}
            title={selected ? 'Selected — click to deselect' : 'Open this step in the inspector'}
          >
            <span class="step-glyph" aria-hidden="true">
              {#if tool.status === 'running'}
                <span class="glyph running">●</span>
              {:else if tool.status === 'error'}
                <span class="glyph error">✕</span>
              {:else}
                <span class="glyph done">✓</span>
              {/if}
            </span>
            <span class="step-name">{tool.name}</span>
            {#if summary}
              <span class="step-summary" title={summary}>{summary}</span>
            {/if}
            {#if tool.diff && tool.diff.trim().length > 0}
              <span class="step-badge diff">DIFF</span>
            {/if}
            {#if tool.truncated}
              <span class="step-badge trunc">TRUNCATED</span>
            {/if}
            <span class="step-duration">
              {tool.status === 'running' ? 'running…' : formatDuration(tool.durationMs)}
            </span>
          </button>
          {#if hasPreview}
            <button
              type="button"
              class="step-toggle"
              class:open={previewOpen}
              aria-expanded={previewOpen}
              aria-label={previewOpen
                ? `Hide ${tool.name} output preview`
                : `Show ${tool.name} output preview`}
              onclick={() => togglePreview(tool.callId, previewOpen)}
              title={previewOpen ? 'Hide output preview' : 'Preview output'}
            >
              <span class="chev" class:open={previewOpen} aria-hidden="true">▸</span>
            </button>
          {/if}
        </div>

        {#if previewOpen}
          <div class="step-preview">
            {#if tool.status === 'running' && tool.output.length === 0}
              {#if tool.progress.length > 0}
                <pre class="preview-pre">{tool.progress}</pre>
              {:else}
                <div class="preview-empty">Still running — output streams here when it lands.</div>
              {/if}
            {:else if tool.output.length > 0}
              <pre class="preview-pre">{preview.text}{#if preview.truncated}{'\n'}…{/if}</pre>
              <div class="preview-foot">
                {#if preview.truncated}
                  <span>Preview clipped · open the inspector for the full output.</span>
                {:else}
                  <span>{tool.output.split('\n').length} lines · open the inspector for arguments.</span>
                {/if}
                {#if tool.isError}
                  <span class="preview-flag error">error</span>
                {/if}
                {#if tool.truncated}
                  <span class="preview-flag">truncated by runtime</span>
                {/if}
              </div>
            {:else}
              <div class="preview-empty">No output recorded.</div>
            {/if}
          </div>
        {/if}
      </li>
    {/each}
  </ol>
</section>

<style>
  .timeline {
    overflow: hidden;
    border: 1px solid var(--line);
    border-radius: 6px;
    background: rgba(16, 22, 31, 0.72);
  }

  .timeline-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 5px 10px 5px 12px;
    border-bottom: 1px solid var(--line-soft);
    background: var(--code-head);
  }

  .timeline-count {
    font-family: var(--font-mono);
    font-size: 9px;
    color: var(--muted-2);
    white-space: nowrap;
  }

  .running-count {
    color: var(--copper);
  }

  .steps {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .step + .step {
    border-top: 1px solid var(--line-soft);
  }

  .step-row {
    display: flex;
    align-items: stretch;
    min-width: 0;
  }

  .step-main {
    display: flex;
    align-items: center;
    gap: 8px;
    flex: 1;
    min-width: 0;
    padding: 7px 10px 7px 12px;
    border: 0;
    background: transparent;
    color: var(--text-soft);
    text-align: left;
    cursor: pointer;
    transition: background-color 110ms ease;
  }

  .step-main:hover {
    background: rgba(255, 176, 102, 0.055);
  }

  .step.selected .step-main {
    background: var(--copper-dim);
    box-shadow: inset 2px 0 0 var(--copper);
  }

  .step-glyph {
    flex: none;
    display: inline-flex;
    width: 14px;
    justify-content: center;
    font-family: var(--font-mono);
    font-size: 11px;
    line-height: 1;
  }

  .glyph.running {
    color: var(--copper);
    animation: tc-pulse 1.1s ease-in-out infinite;
  }

  .glyph.done {
    color: var(--success);
  }

  .glyph.error {
    color: var(--danger);
  }

  .step-name {
    flex: none;
    font-family: var(--font-mono);
    font-size: 11.5px;
    font-weight: 650;
    letter-spacing: 0.01em;
    color: var(--copper-soft);
  }

  .step.selected .step-name {
    color: var(--copper);
  }

  .step.error .step-name {
    color: var(--danger);
  }

  .step-summary {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--font-mono);
    font-size: 10.5px;
    color: var(--muted);
  }

  .step-badge {
    flex: none;
    padding: 1px 4px;
    border: 1px solid var(--line);
    border-radius: 2px;
    font-family: var(--font-mono);
    font-size: 7.5px;
    font-weight: 600;
    letter-spacing: 0.08em;
    line-height: 1.5;
  }

  .step-badge.diff {
    border-color: var(--mint-line);
    background: var(--mint-dim);
    color: var(--mint);
  }

  .step-badge.trunc {
    color: var(--warning);
    border-color: rgba(232, 194, 122, 0.32);
  }

  .step-duration {
    flex: none;
    margin-left: auto;
    font-family: var(--font-mono);
    font-size: 9.5px;
    font-variant-numeric: tabular-nums;
    color: var(--muted-2);
    white-space: nowrap;
  }

  .step-toggle {
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 32px;
    padding: 0;
    border: 0;
    border-left: 1px solid var(--line-soft);
    background: transparent;
    color: var(--muted);
    cursor: pointer;
    transition:
      color 110ms ease,
      background-color 110ms ease;
  }

  .step-toggle:hover {
    background: var(--panel-raised);
    color: var(--copper);
  }

  .chev {
    display: inline-block;
    font-size: 10px;
    line-height: 1;
    transition: transform 120ms ease;
  }

  .chev.open {
    transform: rotate(90deg);
  }

  .step-preview {
    padding: 8px 12px 10px;
    border-top: 1px dashed var(--line-soft);
    background: var(--code-bg);
  }

  .preview-pre {
    margin: 0;
    max-height: 190px;
    overflow: auto;
    color: var(--text-soft);
    font-family: var(--font-mono);
    font-size: 10.5px;
    line-height: 1.58;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }

  .preview-foot {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    margin-top: 7px;
    color: var(--muted-2);
    font-family: var(--font-mono);
    font-size: 8.5px;
    letter-spacing: 0.02em;
  }

  .preview-flag {
    padding: 0 4px;
    border: 1px solid var(--line);
    border-radius: 2px;
    color: var(--warning);
  }

  .preview-flag.error {
    border-color: var(--danger-line);
    color: var(--danger);
  }

  .preview-empty {
    color: var(--muted);
    font-family: var(--font-mono);
    font-size: 10px;
    font-style: italic;
  }
</style>
