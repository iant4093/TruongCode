<script lang="ts">
  let { onPick }: { onPick: (prompt: string) => void } = $props();

  interface Hint {
    label: string;
    blurb: string;
    prompt: string;
  }

  const hints: Hint[] = [
    {
      label: 'Explain this repo',
      blurb: 'architecture & entry points',
      prompt:
        'Explain this repository: its architecture, the main modules, and how the pieces fit together.',
    },
    {
      label: 'Fix a failing test',
      blurb: 'reproduce, patch, verify',
      prompt: 'Find the failing test, fix the underlying bug, and run the relevant tests to verify.',
    },
    {
      label: 'Review the current diff',
      blurb: 'bugs, regressions, edge cases',
      prompt:
        'Review the current uncommitted diff for bugs, regressions, and missed edge cases. Be specific about file and line.',
    },
    {
      label: 'Map a feature',
      blurb: 'trace it end to end',
      prompt:
        'Map out how session persistence works end to end: storage schema, repository API, and the UI state that reads it.',
    },
  ];

  // Ruler ticks under the decorative tide gauge (purely visual).
  const ticks = Array.from({ length: 25 }, (_, index) => index * 13 + 2);
</script>

<section class="empty" aria-labelledby="empty-title">
  <div class="tide-gauge" aria-hidden="true">
    <svg viewBox="0 0 320 56" fill="none">
      <line x1="0" y1="44" x2="320" y2="44" stroke="currentColor" stroke-opacity="0.22" />
      {#each ticks as x, index (x)}
        <line
          x1={x}
          y1="44"
          x2={x}
          y2={index % 5 === 0 ? 33 : 39}
          stroke="currentColor"
          stroke-opacity={index % 5 === 0 ? 0.36 : 0.2}
        />
      {/each}
      <path
        d="M2 28 C 34 8, 58 46, 94 28 S 148 10, 184 28 S 244 46, 280 26 S 308 18, 318 22"
        stroke="var(--copper)"
        stroke-width="1.5"
        stroke-linecap="round"
      />
      <path
        d="M2 36 C 34 20, 58 50, 94 36 S 148 22, 184 36 S 244 50, 280 35 S 308 30, 318 32"
        stroke="var(--mint)"
        stroke-width="1"
        stroke-opacity="0.55"
        stroke-linecap="round"
      />
      <circle cx="94" cy="28" r="2.6" fill="var(--ink)" stroke="var(--copper)" stroke-width="1.5" />
      <circle cx="280" cy="26" r="2.6" fill="var(--ink)" stroke="var(--mint)" stroke-width="1.5" />
    </svg>
  </div>

  <p class="eyebrow empty-eyebrow">COPPER TIDE WORKBENCH · RUN LEDGER</p>
  <h2 id="empty-title">Start a thread.</h2>
  <p class="lede">
    Describe a change, ask a question, or point at a failing test. The local Rust runtime runs the
    tools; the ledger keeps every step, diff and token on the record.
  </p>

  <div class="hints" role="group" aria-label="Suggested prompts">
    {#each hints as hint (hint.label)}
      <button type="button" class="hint" onclick={() => onPick(hint.prompt)}>
        <span class="hint-glyph" aria-hidden="true">+</span>
        <span class="hint-body">
          <span class="hint-label">{hint.label}</span>
          <span class="hint-blurb">{hint.blurb}</span>
        </span>
        <span class="hint-arrow" aria-hidden="true">↵</span>
      </button>
    {/each}
  </div>
  <p class="hint-note">Pick a prompt to fill the composer — nothing runs until you send it.</p>

  <dl class="empty-facts" aria-label="How the workbench works">
    <div>
      <dt>Build</dt>
      <dd>Full tool access for edits, shell and tests.</dd>
    </div>
    <div>
      <dt>Plan</dt>
      <dd>Read-only analysis before touching the workspace.</dd>
    </div>
    <div>
      <dt>Ledger</dt>
      <dd>Every tool call is inspectable, with side-by-side diffs.</dd>
    </div>
  </dl>
</section>

<style>
  .empty {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 0;
    max-width: 640px;
    margin: 0 auto;
    padding: clamp(28px, 7vh, 72px) 8px 32px;
    animation: tc-rise 260ms ease both;
  }

  .tide-gauge {
    width: min(320px, 100%);
    margin-bottom: 26px;
    color: var(--text);
  }

  .tide-gauge svg {
    display: block;
    width: 100%;
    height: auto;
  }

  .empty-eyebrow {
    color: var(--copper);
    margin: 0 0 10px;
  }

  h2 {
    margin: 0;
    font-size: clamp(2rem, 4.4vw, 2.7rem);
    font-weight: 640;
    letter-spacing: -0.035em;
    line-height: 1.04;
    color: var(--text);
  }

  .lede {
    max-width: 54ch;
    margin: 14px 0 24px;
    color: var(--text-soft);
    font-size: 14.5px;
    line-height: 1.65;
  }

  .hints {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 8px;
    width: 100%;
  }

  .hint {
    display: flex;
    align-items: center;
    gap: 10px;
    min-width: 0;
    padding: 10px 12px;
    border: 1px solid var(--line);
    border-radius: 5px;
    background: rgba(19, 25, 34, 0.72);
    color: var(--text);
    text-align: left;
    cursor: pointer;
    transition:
      border-color 130ms ease,
      background-color 130ms ease,
      transform 130ms ease;
  }

  .hint:hover {
    border-color: var(--copper-line);
    background: var(--panel-raised);
  }

  .hint:active {
    transform: translateY(1px);
  }

  .hint-glyph {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 20px;
    height: 20px;
    flex: none;
    border: 1px solid var(--copper-line);
    border-radius: 3px;
    color: var(--copper);
    font-family: var(--font-mono);
    font-size: 13px;
    line-height: 1;
  }

  .hint-body {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
    flex: 1;
  }

  .hint-label {
    font-size: 12.5px;
    font-weight: 620;
    color: var(--text);
  }

  .hint-blurb {
    font-family: var(--font-mono);
    font-size: 9.5px;
    letter-spacing: 0.03em;
    color: var(--muted);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .hint-arrow {
    font-family: var(--font-mono);
    font-size: 11px;
    color: var(--muted-2);
  }

  .hint:hover .hint-arrow {
    color: var(--copper);
  }

  .hint-note {
    margin: 10px 0 30px;
    font-family: var(--font-mono);
    font-size: 10px;
    letter-spacing: 0.02em;
    color: var(--muted-2);
  }

  .empty-facts {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 0;
    width: 100%;
    margin: 0;
    padding: 14px 0 0;
    border-top: 1px solid var(--line);
  }

  .empty-facts div {
    padding: 0 14px;
    min-width: 0;
  }

  .empty-facts div:first-child {
    padding-left: 0;
  }

  .empty-facts div + div {
    border-left: 1px solid var(--line-soft);
  }

  .empty-facts dt {
    margin-bottom: 4px;
    font-family: var(--font-mono);
    font-size: 9.5px;
    font-weight: 600;
    letter-spacing: 0.14em;
    text-transform: uppercase;
    color: var(--copper-soft);
  }

  .empty-facts dd {
    margin: 0;
    font-size: 11.5px;
    line-height: 1.5;
    color: var(--muted);
  }

  @media (max-width: 1040px) {
    .hints {
      grid-template-columns: minmax(0, 1fr);
    }

    .empty-facts {
      grid-template-columns: minmax(0, 1fr);
      gap: 8px;
    }

    .empty-facts div {
      padding: 0;
    }

    .empty-facts div + div {
      padding-top: 8px;
      border-top: 1px solid var(--line-soft);
      border-left: 0;
    }
  }
</style>
