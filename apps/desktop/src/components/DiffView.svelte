<script lang="ts">
  // Side-by-side unified diff for the inspector. `lib/diff.ts` does all the
  // parsing/alignment; this component only lays the aligned rows out as two
  // columns with line numbers, add/remove tints, hunk headers and EOF markers.
  import { buildSideBySide, diffFileKind, diffFileLabel } from '../lib/diff';

  let { diff }: { diff: string } = $props();

  const files = $derived(buildSideBySide(diff));
</script>

{#if files.length === 0}
  <p class="diff-empty">No hunks to display in this diff.</p>
{:else}
  <div class="diff-files">
    {#each files as file, fileIndex (fileIndex)}
      {@const label = diffFileLabel(file)}
      {@const kind = diffFileKind(file)}
      <section class="diff-file" aria-label={`Diff for ${label}`}>
        <header class="diff-file-head">
          <span class={`file-kind kind-${kind}`}>
            {kind === 'created' ? 'NEW' : kind === 'deleted' ? 'DELETED' : 'MODIFIED'}
          </span>
          <span class="file-path" title={label}>{label}</span>
          <span
            class="file-stats"
            aria-label={`${file.additions} additions, ${file.deletions} deletions`}
          >
            <span class="stat add">+{file.additions}</span>
            <span class="stat del">−{file.deletions}</span>
          </span>
        </header>

        {#if file.hunks.length === 0}
          <p class="diff-empty">No line changes were recorded for this file.</p>
        {:else}
          <div
            class="diff-scroll"
            role="group"
            aria-label={`Side-by-side diff for ${label}`}
          >
            <table class="diff-table">
              <caption class="sr-only">
                Side-by-side diff for {label}: old lines on the left, new lines on the right.
              </caption>
              <colgroup>
                <col class="col-lineno" />
                <col class="col-code" />
                <col class="col-lineno" />
                <col class="col-code" />
              </colgroup>
              <thead class="sr-only">
                <tr>
                  <th scope="col">Old line</th>
                  <th scope="col">Old code</th>
                  <th scope="col">New line</th>
                  <th scope="col">New code</th>
                </tr>
              </thead>
              <tbody>
                {#each file.hunks as hunk, hunkIndex (hunkIndex)}
                  <tr class="hunk-row">
                    <th colspan="4" scope="colgroup" class="hunk-cell">
                      <span class="hunk-header">{hunk.header}</span>
                      {#if hunk.section}
                        <span class="hunk-section">{hunk.section}</span>
                      {/if}
                    </th>
                  </tr>
                  {#each hunk.rows as row, rowIndex (rowIndex)}
                    <tr class={`diff-row row-${row.kind}`}>
                      <td class="lineno old-lineno" aria-hidden="true">
                        {row.old?.lineNumber ?? ''}
                      </td>
                      <td
                        class="code old-code"
                        class:removed={row.old?.kind === 'remove'}
                        class:context={row.old?.kind === 'context'}
                        class:blank={row.old === null}
                      >
                        {#if row.old}
                          <span class="marker" aria-hidden="true">
                            {row.old.kind === 'remove' ? '−' : ' '}
                          </span>
                          <span class="code-text">{row.old.text || '\u00a0'}</span>
                          {#if row.old.noNewline}
                            <span class="eof-note">no newline at end of file</span>
                          {/if}
                        {/if}
                      </td>
                      <td class="lineno new-lineno" aria-hidden="true">
                        {row.new?.lineNumber ?? ''}
                      </td>
                      <td
                        class="code new-code"
                        class:added={row.new?.kind === 'add'}
                        class:context={row.new?.kind === 'context'}
                        class:blank={row.new === null}
                      >
                        {#if row.new}
                          <span class="marker" aria-hidden="true">
                            {row.new.kind === 'add' ? '+' : ' '}
                          </span>
                          <span class="code-text">{row.new.text || '\u00a0'}</span>
                          {#if row.new.noNewline}
                            <span class="eof-note">no newline at end of file</span>
                          {/if}
                        {/if}
                      </td>
                    </tr>
                  {/each}
                {/each}
              </tbody>
            </table>
          </div>
        {/if}
      </section>
    {/each}
  </div>
{/if}

<style>
  .diff-files {
    display: flex;
    flex-direction: column;
    gap: 10px;
    min-width: 0;
  }

  .diff-file {
    min-width: 0;
    overflow: hidden;
    border: 1px solid var(--line);
    border-radius: 6px;
    background: var(--code-bg);
  }

  .diff-file-head {
    display: flex;
    align-items: flex-start;
    gap: 7px;
    padding: 6px 8px;
    border-bottom: 1px solid var(--line-soft);
    background: var(--panel-raised);
    font-family: var(--font-mono);
  }

  .file-kind {
    flex: none;
    margin-top: 1px;
    padding: 1px 4px;
    border: 1px solid var(--line);
    border-radius: 2px;
    font-size: 7.5px;
    font-weight: 600;
    letter-spacing: 0.08em;
    line-height: 1.5;
  }

  .kind-modified {
    border-color: var(--copper-line);
    color: var(--copper-soft);
  }

  .kind-created {
    border-color: var(--mint-line);
    color: var(--success);
  }

  .kind-deleted {
    border-color: var(--danger-line);
    color: var(--danger);
  }

  .file-path {
    flex: 1;
    min-width: 0;
    display: -webkit-box;
    line-clamp: 2;
    -webkit-line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
    overflow-wrap: anywhere;
    color: var(--text);
    font-size: 10.5px;
    line-height: 1.45;
  }

  .file-stats {
    flex: none;
    display: inline-flex;
    gap: 6px;
    margin-top: 1px;
    font-size: 9px;
    line-height: 1.5;
    font-variant-numeric: tabular-nums;
  }

  .stat.add {
    color: var(--success);
  }

  .stat.del {
    color: var(--danger);
  }

  .diff-scroll {
    overflow-x: auto;
  }

  .diff-scroll:focus-visible {
    outline: 2px solid var(--copper);
    outline-offset: -2px;
  }

  .diff-table {
    width: 100%;
    border-collapse: collapse;
    table-layout: fixed;
  }

  .col-lineno {
    width: 27px;
  }

  .lineno {
    width: 27px;
    padding: 2px 3px 2px 2px;
    border-right: 1px solid var(--line-soft);
    background: var(--code-bg);
    color: var(--muted-2);
    font-family: var(--font-mono);
    font-size: 9px;
    line-height: 1.72;
    text-align: right;
    vertical-align: top;
    font-variant-numeric: tabular-nums;
    user-select: none;
  }

  .code {
    padding: 2px 5px;
    border-right: 1px solid var(--line-soft);
    color: var(--text-soft);
    font-family: var(--font-mono);
    font-size: 10px;
    line-height: 1.72;
    text-align: left;
    vertical-align: top;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    word-break: break-word;
  }

  .new-code {
    border-right: 0;
  }

  .old-code.removed {
    background: var(--diff-del-bg);
    color: var(--diff-del-fg);
  }

  .new-code.added {
    background: var(--diff-add-bg);
    color: var(--diff-add-fg);
  }

  .code.context {
    color: var(--text-soft);
  }

  .code.blank {
    background-image: repeating-linear-gradient(
      -45deg,
      transparent 0,
      transparent 4px,
      rgba(232, 237, 243, 0.035) 4px,
      rgba(232, 237, 243, 0.035) 5px
    );
  }

  .marker {
    display: inline-block;
    width: 1ch;
    color: var(--muted-2);
    user-select: none;
  }

  .old-code.removed .marker {
    color: var(--danger);
  }

  .new-code.added .marker {
    color: var(--success);
  }

  .code-text {
    white-space: pre-wrap;
  }

  .eof-note {
    display: block;
    margin-top: 3px;
    padding-top: 3px;
    border-top: 1px dashed var(--line-soft);
    color: var(--muted-2);
    font-size: 8.5px;
    font-style: italic;
    line-height: 1.5;
  }

  .hunk-cell {
    padding: 5px 8px;
    border-top: 1px solid var(--line-soft);
    border-bottom: 1px solid var(--line-soft);
    background: var(--diff-hunk-bg);
    color: var(--mint);
    font-family: var(--font-mono);
    font-size: 8.5px;
    font-weight: 500;
    line-height: 1.5;
    text-align: left;
    overflow-wrap: anywhere;
  }

  .hunk-row:first-child .hunk-cell {
    border-top: 0;
  }

  .hunk-header {
    color: var(--mint);
  }

  .hunk-section {
    margin-left: 7px;
    color: var(--muted);
    font-style: italic;
  }

  .diff-empty {
    margin: 0;
    padding: 10px 12px;
    color: var(--muted);
    font-size: 11.5px;
    line-height: 1.5;
  }
</style>
