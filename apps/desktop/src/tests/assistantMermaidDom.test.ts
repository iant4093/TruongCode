// @vitest-environment jsdom
// T112: Mermaid diagrams in assistant prose.
//
// The transcript (TurnCard) passes `mermaid="closed"` to MarkdownView: fully
// closed ```mermaid fences in settled assistant prose render through the T104
// MermaidDiagram pipeline; an unfinished fence stays a plain code block and the
// streaming tail stays plain text (no marked/DOMPurify, no partial HTML, no
// early diagram/error). The FileViewer's `mermaid` (true) mode is unchanged.
//
// `renderMermaidDiagram` is mocked here (the real SVG pipeline is covered by
// mermaid.test.ts and the Playwright QA); lazy Shiki is stubbed so code blocks
// stay deterministic.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { createTranscriptScanner } from '../lib/findDom';
import { MarkdownView } from '../components/MarkdownView';
import { TurnCard } from '../components/TurnCard';
import { APPEARANCE_CHANGE_EVENT } from '../lib/preferences';
import {
  emptyTotals,
  type TextBlock,
  type ToolStepView,
  type TurnView,
} from '../lib/ledger';
import type { SessionLinkTarget } from '../lib/sessionMentions';
import type { MermaidRenderInput, RenderedMermaidDiagram } from '../lib/mermaid';

vi.mock('../lib/mermaid', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../lib/mermaid')>();
  return {
    ...actual,
    renderMermaidDiagram: vi.fn(),
    applyInlineSvgStyles: vi.fn(actual.applyInlineSvgStyles),
  };
});
vi.mock('../lib/highlight', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../lib/highlight')>();
  return {
    ...actual,
    isHighlighterReady: vi.fn(() => false),
    ensureHighlighter: vi.fn(async () => true),
    highlightCode: vi.fn(() => null),
  };
});
vi.mock('../lib/clipboard', () => ({ copyToClipboard: vi.fn(async () => true) }));

import { copyToClipboard } from '../lib/clipboard';
import { applyInlineSvgStyles, renderMermaidDiagram } from '../lib/mermaid';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const FLOW = 'flowchart TD\n  A[Start] --> B{Ready?}\n  B -->|Yes| C[Done]';
const SEQUENCE = 'sequenceDiagram\n  Alice->>Bob: Hello';
const BROKEN = 'flowchart TD\n  A --> --> B';
const SESSION_LINKS: ReadonlyMap<string, SessionLinkTarget> = new Map();

let container: HTMLDivElement;
let root: Root;

function encoded(code: string): string {
  return encodeURIComponent(code);
}

/** Default mock: resolves with a safe SVG that encodes the scheme + source. */
function resolveDefault(input: MermaidRenderInput): Promise<RenderedMermaidDiagram> {
  return Promise.resolve({
    svg:
      `<svg viewBox="0 0 10 10" data-test-svg="true" data-scheme="${input.scheme ?? 'auto'}" ` +
      `data-preset="${String(input.preset ?? 'auto')}" data-code="${encoded(input.code)}" ` +
      `role="graphics-document document"><text>diagram</text></svg>`,
    diagramType: input.code.startsWith('sequenceDiagram') ? 'sequence' : 'flowchart-v2',
  });
}

async function flush(rounds = 10): Promise<void> {
  await act(async () => {
    for (let index = 0; index < rounds; index += 1) {
      await Promise.resolve();
    }
  });
}

function mount(element: ReturnType<typeof createElement>): void {
  act(() => {
    root.render(element);
  });
}

function maybe<T extends Element = HTMLElement>(selector: string): T | null {
  return container.querySelector<T>(selector);
}

function q<T extends Element = HTMLElement>(selector: string): T {
  const node = container.querySelector<T>(selector);
  if (node === null) throw new Error(`Missing ${selector}`);
  return node;
}

async function click(node: Element): Promise<void> {
  act(() => {
    node.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));
  });
  await flush();
}

function setAppearance(scheme: 'dark' | 'light', preset = 'default'): void {
  document.documentElement.dataset.resolvedScheme = scheme;
  document.documentElement.dataset.themePreset = preset;
}

function emitAppearanceChange(): void {
  act(() => {
    window.dispatchEvent(new Event(APPEARANCE_CHANGE_EVENT));
  });
}

function textBlock(id: string, seq: number, text: string): TextBlock {
  return { kind: 'text', id, seq, messageId: `msg-${id}`, text };
}

function toolStep(seq: number, callId: string): ToolStepView {
  return {
    callId,
    messageId: 'msg-tool',
    name: 'read',
    arguments: { path: 'src/login.ts' },
    argumentsText: '{"path":"src/login.ts"}',
    status: 'completed',
    progress: '',
    output: 'export async function login() {}',
    isError: false,
    truncated: false,
    images: [],
    diff: null,
    durationMs: 14,
    startedAt: 1,
    finishedAt: 2,
    seq,
  };
}

function makeTurn(overrides: Partial<TurnView> = {}): TurnView {
  return {
    id: 'turn-1',
    request: { id: 'user-1', text: 'Draw a Mermaid login flow.', createdAt: 1 },
    blocks: [],
    tools: [],
    notices: [],
    usage: emptyTotals(),
    steps: 0,
    status: 'completed',
    startedAt: 1,
    finishedAt: 2,
    sequence: 20,
    ...overrides,
  };
}

const noop = () => undefined;
const turnProps = {
  selectedCallId: null,
  onSelectTool: noop,
  onForkHere: noop,
  onRewindHere: noop,
  onOpenSessionLink: noop,
  onQuote: noop,
};

function renderTurn(
  turn: TurnView,
  sessionLinks: ReadonlyMap<string, SessionLinkTarget> = SESSION_LINKS,
): void {
  act(() => {
    root.render(
      createElement(TurnCard, {
        turn,
        ...turnProps,
        sessionLinks,
      }),
    );
  });
}

beforeEach(() => {
  vi.mocked(renderMermaidDiagram).mockReset();
  vi.mocked(renderMermaidDiagram).mockImplementation(resolveDefault);
  vi.mocked(applyInlineSvgStyles).mockClear();
  vi.mocked(copyToClipboard).mockReset();
  vi.mocked(copyToClipboard).mockResolvedValue(true);
  setAppearance('dark', 'default');
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.restoreAllMocks();
  vi.clearAllMocks();
  delete document.documentElement.dataset.resolvedScheme;
  delete document.documentElement.dataset.themePreset;
  delete (window as unknown as { __pwned?: unknown }).__pwned;
});

// ---------------------------------------------------------------------------
// MarkdownView `mermaid="closed"` (the transcript mode)
// ---------------------------------------------------------------------------

describe('T112 MarkdownView closed-only mermaid mode', () => {
  it('renders closed mermaid fences and keeps non-mermaid code, inline code and prose', async () => {
    const source = [
      '# Plan',
      '',
      'Use `mermaid` inline and [docs](https://example.com/docs).',
      '',
      '```mermaid',
      FLOW,
      '```',
      '',
      '```ts',
      'const answer = 42;',
      '```',
      '',
      '```mermaid',
      SEQUENCE,
      '```',
      '',
      'Outro.',
    ].join('\n');
    mount(createElement(MarkdownView, { text: source, mermaid: 'closed' }));
    await flush(16);

    expect(renderMermaidDiagram).toHaveBeenCalledTimes(2);
    expect(vi.mocked(renderMermaidDiagram).mock.calls[0]![0]).toMatchObject({
      code: FLOW,
      scheme: 'dark',
      preset: 'default',
    });
    expect(vi.mocked(renderMermaidDiagram).mock.calls[1]![0]).toMatchObject({
      code: SEQUENCE,
      scheme: 'dark',
    });
    expect(container.querySelectorAll('[data-md-mermaid]')).toHaveLength(2);
    expect(q('[data-md-mermaid] figure[role="img"]')).toBeTruthy();
    // Non-Mermaid code stays the existing Shiki/plain code block; Mermaid
    // fences are not duplicated as code blocks.
    expect(container.querySelectorAll('.md-code')).toHaveLength(1);
    expect(q('.md-code[data-lang="ts"]').textContent).toContain('const answer = 42;');
    expect(maybe('.md-code[data-lang="mermaid"]')).toBeNull();
    // Inline code and the rest of the Markdown pipeline are untouched.
    expect(q('.md-body p code').textContent).toBe('mermaid');
    expect(q('h1').textContent).toBe('Plan');
    expect(q('a').getAttribute('href')).toBe('https://example.com/docs');
    expect(container.textContent).toContain('Outro.');
  });

  it('keeps an unclosed mermaid fence as a code block (no diagram, no error card)', async () => {
    const source = '# Draft\n\n```mermaid\nflowchart TD\n  A --> B\n  B --> C\n';
    mount(createElement(MarkdownView, { text: source, mermaid: 'closed' }));
    await flush(16);

    expect(renderMermaidDiagram).not.toHaveBeenCalled();
    expect(maybe('[data-md-mermaid]')).toBeNull();
    expect(maybe('[data-mermaid-error]')).toBeNull();
    expect(q('h1').textContent).toBe('Draft');
    const code = q('.md-code[data-lang="mermaid"]');
    expect(code.textContent).toContain('flowchart TD');
    expect(code.textContent).toContain('B --> C');
    // T104's default (`mermaid` true) still renders an unclosed fence as a
    // diagram: the closed-only rule is opt-in for assistant prose.
    act(() => root.unmount());
    root = createRoot(container);
    container.innerHTML = '';
    vi.mocked(renderMermaidDiagram).mockClear();
    mount(createElement(MarkdownView, { text: source, mermaid: true }));
    await flush(16);
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(1);
    expect(q('[data-md-mermaid] figure[data-mermaid-state="ready"]')).toBeTruthy();
    expect(maybe('.md-code[data-lang="mermaid"]')).toBeNull();
  });

  it('renders closed diagrams before an unclosed fence and leaves the trailing fence as code', async () => {
    const source = [
      'Closed first:',
      '',
      '```mermaid',
      FLOW,
      '```',
      '',
      'Now an unfinished one:',
      '',
      '```mermaid',
      'sequenceDiagram',
      '  Alice->>Bob: partial',
    ].join('\n');
    mount(createElement(MarkdownView, { text: source, mermaid: 'closed' }));
    await flush(16);

    expect(renderMermaidDiagram).toHaveBeenCalledTimes(1);
    expect(vi.mocked(renderMermaidDiagram).mock.calls[0]![0]).toMatchObject({ code: FLOW });
    expect(container.querySelectorAll('[data-md-mermaid]')).toHaveLength(1);
    expect(q('[data-md-mermaid] figure[data-mermaid-state="ready"]')).toBeTruthy();
    const code = q('.md-code[data-lang="mermaid"]');
    expect(code.textContent).toContain('Alice->>Bob: partial');
    expect(maybe('[data-mermaid-error]')).toBeNull();
    expect(container.textContent).toContain('Now an unfinished one:');
  });

  it('does not treat mermaid-looking content in other fences or inline code as diagrams', async () => {
    const source =
      'Inline `mermaid` and ```` ```mermaid ```` stay text.\n\n' +
      '````md\n```mermaid\nflowchart TD\n  A --> B\n```\n````\n\n' +
      '```text\n```mermaid\nflowchart TD\n  A --> B\n```\n```\n';
    mount(createElement(MarkdownView, { text: source, mermaid: 'closed' }));
    await flush(16);

    expect(renderMermaidDiagram).not.toHaveBeenCalled();
    expect(maybe('[data-md-mermaid]')).toBeNull();
    expect(container.textContent).toContain('```mermaid');
    expect(q('.md-code[data-lang="text"]').textContent).toContain('flowchart TD');
  });

  it('default (no mermaid prop) keeps closed fences on the existing code-block path', async () => {
    mount(createElement(MarkdownView, { text: '```mermaid\n' + FLOW + '\n```\n' }));
    await flush();

    expect(renderMermaidDiagram).not.toHaveBeenCalled();
    expect(maybe('[data-md-mermaid]')).toBeNull();
    expect(q('.md-code[data-lang="mermaid"]').textContent).toContain('flowchart TD');
  });
});

// ---------------------------------------------------------------------------
// TurnCard: final answer + streamed finalization
// ---------------------------------------------------------------------------

describe('T112 assistant prose diagrams in TurnCard', () => {
  it('renders closed flowchart + sequence fences in a final answer, keeping Shiki code, inline code, links and tables', async () => {
    const answer = [
      '## Login flow',
      '',
      'Here is the **flow** with `sessionToken` and a [guide](https://example.com/guide).',
      '',
      '```mermaid',
      FLOW,
      '```',
      '',
      '```ts',
      'const token = await login(user);',
      '```',
      '',
      'Then refresh:',
      '',
      '```mermaid',
      SEQUENCE,
      '```',
      '',
      '| step | owner |',
      '| --- | --- |',
      '| login | app |',
    ].join('\n');
    renderTurn(
      makeTurn({
        blocks: [textBlock('b1', 0, answer)],
        sequence: 2,
      }),
    );
    await flush(16);

    expect(renderMermaidDiagram).toHaveBeenCalledTimes(2);
    expect(vi.mocked(renderMermaidDiagram).mock.calls[0]![0]).toEqual({
      code: FLOW,
      scheme: 'dark',
      preset: 'default',
    });
    expect(vi.mocked(renderMermaidDiagram).mock.calls[1]![0]).toEqual({
      code: SEQUENCE,
      scheme: 'dark',
      preset: 'default',
    });
    const diagrams = container.querySelectorAll('[data-md-mermaid]');
    expect(diagrams).toHaveLength(2);
    for (const diagram of Array.from(diagrams)) {
      const figure = diagram.querySelector('figure[role="img"]');
      expect(figure).toBeTruthy();
      expect(figure?.getAttribute('aria-label')).toBe('Mermaid diagram');
      expect(diagram.querySelector('[data-mermaid-svg] svg')).toBeTruthy();
    }
    expect(diagrams[0]!.querySelector('[data-mermaid-svg] svg')?.getAttribute('data-code')).toBe(
      encoded(FLOW),
    );
    expect(diagrams[1]!.querySelector('[data-mermaid-svg] svg')?.getAttribute('data-code')).toBe(
      encoded(SEQUENCE),
    );

    // Non-Mermaid code stays the existing Shiki/plain fenced block; the
    // mermaid fences are not rendered as code.
    expect(container.querySelectorAll('.md-code')).toHaveLength(1);
    expect(q('.md-code[data-lang="ts"]').textContent).toContain('const token = await login(user);');
    expect(maybe('.md-code[data-lang="mermaid"]')).toBeNull();
    // Prose/inline code/links/tables and the user request are unchanged.
    expect(q('.turn-feed h2').textContent).toBe('Login flow');
    expect(q('.turn-feed strong').textContent).toBe('flow');
    expect(q('.turn-feed p code').textContent).toBe('sessionToken');
    expect(q('.turn-feed a').getAttribute('href')).toBe('https://example.com/guide');
    expect(q('.turn-feed table td').textContent).toBe('login');
    expect(q('.turn-bubble-text').textContent).toBe('Draw a Mermaid login flow.');
    expect(container.querySelectorAll('.turn-bubble [data-md-mermaid]')).toHaveLength(0);

    // Copy response still copies the raw Markdown source (fences included).
    await click(q('.turn-copy-button'));
    expect(copyToClipboard).toHaveBeenCalledTimes(1);
    const copied = vi.mocked(copyToClipboard).mock.calls[0]![0];
    expect(copied).toBe(answer);
    expect(copied).toContain('```mermaid');
    expect(copied).toContain(FLOW);
  });

  it('keeps the streaming tail plain, renders a settled block once, and reveals the final diagram only on settle', async () => {
    const settledText = `Here is the flow:\n\n\`\`\`mermaid\n${FLOW}\n\`\`\`\n\nI'll check the file next.`;
    const tailPartial = 'Now the sequence:\n\n```mermaid\nsequenceDiagram\n  Alice->>Bob: Hel';
    const tailFinal = `Now the sequence:\n\n\`\`\`mermaid\n${SEQUENCE}\n\`\`\`\n\nDone.`;

    // 1. Streaming tail only: plain text, no Markdown parse and no diagram yet.
    renderTurn(
      makeTurn({
        status: 'streaming',
        blocks: [textBlock('b1', 0, settledText)],
        sequence: 1,
      }),
    );
    await flush();
    expect(renderMermaidDiagram).not.toHaveBeenCalled();
    expect(maybe('[data-md-mermaid]')).toBeNull();
    expect(q('.md-streaming').textContent).toBe(settledText);
    expect(maybe('.md-body')).toBeNull();

    // 2. A tool step follows: the first block settles and becomes MarkdownView,
    //    so its closed fence renders while the turn is still streaming.
    renderTurn(
      makeTurn({
        status: 'streaming',
        blocks: [textBlock('b1', 0, settledText)],
        tools: [toolStep(1, 'call-1')],
        sequence: 2,
      }),
    );
    await flush(16);
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(1);
    expect(vi.mocked(renderMermaidDiagram).mock.calls[0]![0]).toMatchObject({
      code: FLOW,
      scheme: 'dark',
    });
    const firstFigure = q('[data-md-mermaid] figure[data-mermaid-state="ready"]');
    expect(maybe('.md-streaming')).toBeNull();

    // 3. A new streaming tail appears. Its unfinished fence + raw HTML are
    //    plain text (never parsed, never a diagram); the settled diagram stays
    //    the same DOM node and is not rendered again.
    renderTurn(
      makeTurn({
        status: 'streaming',
        blocks: [
          textBlock('b1', 0, settledText),
          textBlock('b2', 3, `${tailPartial}<img src=x onerror="window.__pwned = 1"> **not yet**`),
        ],
        tools: [toolStep(1, 'call-1')],
        sequence: 4,
      }),
    );
    await flush(16);
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(1);
    expect(q('.md-streaming').textContent).toContain('Alice->>Bob: Hel');
    expect(maybe('.md-streaming strong')).toBeNull();
    expect(container.querySelector('img')).toBeNull();
    expect(q('[data-md-mermaid] figure[data-mermaid-state="ready"]')).toBe(firstFigure);

    // 4. More tail deltas (and a fresh sessionLinks map, as a parent refresh
    //    would pass) do not re-render or remount the settled diagram.
    renderTurn(
      makeTurn({
        status: 'streaming',
        blocks: [
          textBlock('b1', 0, settledText),
          textBlock('b2', 3, `${tailPartial}lo and more **streaming** text`),
        ],
        tools: [toolStep(1, 'call-1')],
        sequence: 4,
      }),
      new Map(),
    );
    await flush(16);
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(1);
    expect(q('[data-md-mermaid] figure[data-mermaid-state="ready"]')).toBe(firstFigure);
    expect(maybe('.md-streaming strong')).toBeNull();
    expect(q('.md-streaming').textContent).toContain('lo and more **streaming** text');

    // 5. Even after the closing fence has streamed in, the still-streaming tail
    //    stays plain text — the diagram appears only when the block settles.
    renderTurn(
      makeTurn({
        status: 'streaming',
        blocks: [textBlock('b1', 0, settledText), textBlock('b2', 3, tailFinal)],
        tools: [toolStep(1, 'call-1')],
        sequence: 4,
      }),
    );
    await flush(16);
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(1);
    expect(q('[data-md-mermaid] figure[data-mermaid-state="ready"]')).toBe(firstFigure);
    expect(container.querySelectorAll('[data-md-mermaid]')).toHaveLength(1);
    expect(q('.md-streaming').textContent).toBe(tailFinal);
    expect(maybe('.md-streaming strong')).toBeNull();
    expect(maybe('.md-code')).toBeNull();

    // 6. The turn settles with the fence closed: the tail becomes Markdown and
    //    the second diagram appears; the first stays exactly as it was.
    renderTurn(
      makeTurn({
        status: 'completed',
        blocks: [textBlock('b1', 0, settledText), textBlock('b2', 3, tailFinal)],
        tools: [toolStep(1, 'call-1')],
        sequence: 4,
      }),
      new Map(),
    );
    await flush(16);
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(2);
    expect(vi.mocked(renderMermaidDiagram).mock.calls[1]![0]).toMatchObject({
      code: SEQUENCE,
      scheme: 'dark',
    });
    const diagrams = container.querySelectorAll('[data-md-mermaid]');
    expect(diagrams).toHaveLength(2);
    expect(diagrams[0]!.querySelector('figure')).toBe(firstFigure);
    expect(diagrams[1]!.querySelector('figure[data-mermaid-state="ready"]')).toBeTruthy();
    expect(diagrams[1]!.querySelector('[data-mermaid-svg] svg')?.getAttribute('data-code')).toBe(
      encoded(SEQUENCE),
    );
    expect(maybe('.md-streaming')).toBeNull();
    expect(container.textContent).toContain('Done.');
    expect(container.querySelector('img')).toBeNull();
  });

  it('keeps an unclosed Mermaid fence in a settled final answer as a code block (no error card)', async () => {
    const partial = 'Intro\n\n```mermaid\nflowchart TD\n  A --> B\n  B -->';
    renderTurn(makeTurn({ blocks: [textBlock('b1', 0, partial)] }));
    await flush(16);
    expect(renderMermaidDiagram).not.toHaveBeenCalled();
    expect(maybe('[data-md-mermaid]')).toBeNull();
    expect(maybe('[data-mermaid-error]')).toBeNull();
    expect(q('.md-body p').textContent).toBe('Intro');
    expect(q('.md-code[data-lang="mermaid"]').textContent).toContain('B -->');

    // A closed fence earlier in the same answer still renders; only the
    // unclosed trailing fence stays code.
    act(() => root.unmount());
    root = createRoot(container);
    container.innerHTML = '';
    const mixed = [
      'Closed:',
      '',
      '```mermaid',
      FLOW,
      '```',
      '',
      'Truncated:',
      '',
      '```mermaid',
      'sequenceDiagram',
      '  Alice->>Bob: partial',
    ].join('\n');
    renderTurn(makeTurn({ blocks: [textBlock('b2', 0, mixed)] }));
    await flush(16);
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(1);
    expect(vi.mocked(renderMermaidDiagram).mock.calls[0]![0]).toMatchObject({ code: FLOW });
    expect(container.querySelectorAll('[data-md-mermaid]')).toHaveLength(1);
    expect(q('.md-code[data-lang="mermaid"]').textContent).toContain('Alice->>Bob: partial');
    expect(maybe('[data-mermaid-error]')).toBeNull();
    expect(container.textContent).toContain('Truncated:');
  });

  it('shows a per-diagram error with exact source + Retry in the transcript and recovers only the failed block', async () => {
    const brokenCode = `${BROKEN}\n  %% <img src=x onerror="window.__pwned = 1"> & "</script><script>window.__pwned = 2</script>"`;
    let attempts = 0;
    vi.mocked(renderMermaidDiagram).mockImplementation(async (input) => {
      if (input.code.includes('--> -->') && attempts === 0) {
        attempts += 1;
        throw new Error('Parse error on line 2:\n  A --> --> B\n--------^\nExpecting ...');
      }
      return resolveDefault(input);
    });
    const source = [
      'Intro.',
      '',
      '```mermaid',
      FLOW,
      '```',
      '',
      'Middle **prose** survives.',
      '',
      '```mermaid',
      brokenCode,
      '```',
      '',
      'Tail paragraph.',
    ].join('\n');
    renderTurn(makeTurn({ blocks: [textBlock('b1', 0, source)] }));
    await flush(16);

    expect(renderMermaidDiagram).toHaveBeenCalledTimes(2);
    const diagrams = container.querySelectorAll('[data-md-mermaid]');
    expect(diagrams).toHaveLength(2);
    const firstFigure = diagrams[0]!.querySelector('figure[data-mermaid-state="ready"]');
    expect(firstFigure).toBeTruthy();
    const alert = diagrams[1]!.querySelector('[data-mermaid-state="error"]');
    expect(alert).toBeTruthy();
    expect(alert?.getAttribute('role')).toBe('alert');
    expect(alert?.querySelector('.mermaid-error-title')?.textContent).toBe(
      'Could not render this Mermaid diagram',
    );
    expect(alert?.querySelector('[data-mermaid-error-message]')?.textContent).toBe(
      'Parse error on line 2:',
    );
    expect(alert?.querySelector('[data-mermaid-source]')?.textContent).toBe(brokenCode);
    // The malicious source is a React text node, never parsed HTML.
    expect(container.querySelector('img')).toBeNull();
    expect(container.querySelector('script')).toBeNull();
    expect(container.querySelector('iframe')).toBeNull();
    const attributes = Array.from(container.querySelectorAll('*')).flatMap((element) =>
      Array.from(element.attributes).map((attribute) => attribute.name),
    );
    expect(attributes.filter((name) => name.startsWith('on'))).toEqual([]);
    expect(container.innerHTML).not.toContain('<img');
    expect(container.innerHTML).not.toContain('<script');
    expect((window as unknown as { __pwned?: unknown }).__pwned).toBeUndefined();
    expect(q('strong').textContent).toBe('prose');
    expect(container.textContent).toContain('Tail paragraph.');

    // Retry re-renders only the failed block; the good diagram stays mounted.
    await click(diagrams[1]!.querySelector('[data-mermaid-retry]')!);
    await flush(16);
    expect(vi.mocked(renderMermaidDiagram).mock.calls.map(([input]) => input.code)).toEqual([
      FLOW,
      brokenCode,
      brokenCode,
    ]);
    const afterRetry = container.querySelectorAll('[data-md-mermaid]');
    expect(afterRetry).toHaveLength(2);
    expect(afterRetry[0]!.querySelector('figure')).toBe(firstFigure);
    expect(afterRetry[1]!.querySelector('figure[data-mermaid-state="ready"]')).toBeTruthy();
    expect(maybe('[data-mermaid-error]')).toBeNull();
    expect(container.textContent).toContain('Tail paragraph.');
  });

  it('never parses raw HTML from prose, closed fences or code fences', async () => {
    const rawHtml = '<img src=x onerror="window.__pwned = 1"><script>window.__pwned = 2</script>';
    const maliciousMermaid = `flowchart TD\n  A["<img src=x onerror=window.__pwned=3>"] --> B`;
    const source = [
      `Before ${rawHtml}`,
      '',
      '```mermaid',
      maliciousMermaid,
      '```',
      '',
      '```html',
      rawHtml,
      '```',
    ].join('\n');
    renderTurn(makeTurn({ blocks: [textBlock('b1', 0, source)] }));
    await flush(16);

    // The diagram gets the exact source string, but only the sanitized SVG
    // returned by the renderer reaches the DOM.
    expect(vi.mocked(renderMermaidDiagram).mock.calls[0]![0].code).toBe(maliciousMermaid);
    expect(q('[data-md-mermaid] figure[data-mermaid-state="ready"]')).toBeTruthy();
    expect(container.querySelector('img')).toBeNull();
    expect(container.querySelector('script')).toBeNull();
    expect(container.innerHTML).not.toContain('<img');
    expect(container.innerHTML).not.toContain('<script');
    expect((window as unknown as { __pwned?: unknown }).__pwned).toBeUndefined();
    // Raw HTML in Markdown stays escaped literal text.
    expect(container.textContent).toContain('<img src=x');
    expect(q('.md-code[data-lang="html"]').textContent).toContain('<script>');
  });

  it('re-renders transcript diagrams for live Dark/Light and dark-preset changes (no reload)', async () => {
    renderTurn(
      makeTurn({
        blocks: [textBlock('b1', 0, '```mermaid\n' + FLOW + '\n```\n')],
        sequence: 1,
      }),
    );
    await flush(12);
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(1);
    expect(vi.mocked(renderMermaidDiagram).mock.calls[0]![0]).toMatchObject({
      scheme: 'dark',
      preset: 'default',
    });
    expect(q('[data-md-mermaid] figure').getAttribute('data-mermaid-scheme')).toBe('dark');

    setAppearance('light', 'default');
    emitAppearanceChange();
    await flush(12);
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(2);
    expect(vi.mocked(renderMermaidDiagram).mock.calls[1]![0]).toMatchObject({
      scheme: 'light',
      preset: 'default',
    });
    expect(q('[data-md-mermaid] figure').getAttribute('data-mermaid-scheme')).toBe('light');
    expect(maybe('[data-mermaid-state="loading"]')).toBeNull();

    // A dark-only preset change while Light is resolved is a no-op.
    setAppearance('light', 'midnight');
    emitAppearanceChange();
    await flush(12);
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(2);

    setAppearance('dark', 'midnight');
    emitAppearanceChange();
    await flush(12);
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(3);
    expect(vi.mocked(renderMermaidDiagram).mock.calls[2]![0]).toMatchObject({
      scheme: 'dark',
      preset: 'midnight',
    });
    expect(q('[data-md-mermaid] figure').getAttribute('data-mermaid-scheme')).toBe('dark');
    expect(q('[data-md-mermaid] figure').getAttribute('data-mermaid-preset')).toBe('midnight');
  });

  it('leaves user text, reasoning and compaction summaries without diagrams while assistant prose renders', async () => {
    const fence = '```mermaid\n' + FLOW + '\n```';
    const reply = 'Final answer:\n\n```mermaid\n' + SEQUENCE + '\n```\n';
    renderTurn(
      makeTurn({
        request: {
          id: 'user-1',
          text: `Please render this:\n${fence}`,
          createdAt: 1,
        },
        blocks: [
          { kind: 'reasoning', id: 'r1', seq: 1, messageId: 'm-reason', text: `Thinking\n${fence}` },
          { kind: 'compaction', id: 'c1', seq: 2, summary: `Earlier context\n\n${fence}` },
          textBlock('b1', 3, reply),
        ],
        sequence: 5,
      }),
    );
    await flush(16);

    // Only the assistant's final prose fence becomes a diagram.
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(1);
    expect(vi.mocked(renderMermaidDiagram).mock.calls[0]![0]).toMatchObject({ code: SEQUENCE });
    expect(container.querySelectorAll('[data-md-mermaid]')).toHaveLength(1);
    expect(container.querySelector('.turn-bubble [data-md-mermaid]')).toBeNull();
    expect(container.querySelector('.reasoning [data-md-mermaid]')).toBeNull();
    expect(container.querySelector('.compaction-body [data-md-mermaid]')).toBeNull();
    // The user bubble and reasoning keep the raw fence as plain text.
    expect(q('.turn-bubble-text').textContent).toContain('```mermaid');
    expect(q('.reasoning-body').textContent).toContain('flowchart TD');
    // Compaction summaries use the unchanged MarkdownView default (code block).
    expect(q('.compaction-body .md-code[data-lang="mermaid"]').textContent).toContain(FLOW);
    expect(maybe('.compaction-body [data-mermaid-state]')).toBeNull();
  });

  it('renders diagrams independently across many transcript turns', async () => {
    const codes = [
      'flowchart LR\n  A[One] --> B[Two]',
      'sequenceDiagram\n  Carol->>Dan: Third',
      'flowchart TD\n  E[Four] --> F[Five]',
    ];
    const turns = codes.map((code, index) =>
      makeTurn({
        id: `turn-${index + 1}`,
        request: { id: `user-${index + 1}`, text: `Diagram ${index + 1}`, createdAt: index + 1 },
        blocks: [textBlock(`b-${index + 1}`, 0, `Answer ${index + 1}:\n\n\`\`\`mermaid\n${code}\n\`\`\`\n`)],
        sequence: 2,
      }),
    );
    mount(
      createElement(
        'div',
        { className: 'turns' },
        turns.map((turn) => createElement(TurnCard, { key: turn.id, turn, ...turnProps, sessionLinks: SESSION_LINKS })),
      ),
    );
    await flush(16);

    expect(renderMermaidDiagram).toHaveBeenCalledTimes(3);
    expect(vi.mocked(renderMermaidDiagram).mock.calls.map(([input]) => input.code)).toEqual(codes);
    expect(container.querySelectorAll('[data-md-mermaid]')).toHaveLength(3);
    expect(container.querySelectorAll('[data-md-mermaid] figure[data-mermaid-state="ready"]')).toHaveLength(3);
    for (let index = 0; index < codes.length; index += 1) {
      const svg = container
        .querySelectorAll('[data-md-mermaid]')[index]!
        .querySelector('[data-mermaid-svg] svg');
      expect(svg?.getAttribute('data-code')).toBe(encoded(codes[index]!));
    }
    // Each turn keeps its own prose and no turn leaked another turn's diagram.
    expect(container.querySelectorAll('.turn')).toHaveLength(3);
    expect(container.querySelectorAll('.turn')[0]!.textContent).toContain('Answer 1:');
    expect(container.querySelectorAll('.turn')[2]!.textContent).toContain('Answer 3:');
  });
});

describe('native text selection during streaming', () => {
  function select(node: Node, start: number, end: number) {
    const selection = document.getSelection()!;
    selection.setBaseAndExtent(node, start, node, end);
    act(() => { document.dispatchEvent(new Event('selectionchange')); });
    return selection;
  }

  it.each(['completed', 'max_steps', 'cancelled', 'error'] as const)(
    'keeps a backward selection across appends, Find and %s until released',
    async (status) => {
      const start = 'Check **visible**\n🍐';
      const source = start + ' visible';
      const render = (text: string, state: TurnView['status']) =>
        renderTurn(makeTurn({ status: state, blocks: [textBlock('a', 0, text)] }));
      const find = createTranscriptScanner('visible');
      render(start, 'streaming');
      const node = q('.md-streaming').firstChild!;
      const selection = select(node, start.length, 6);
      expect(find(container, container, 0, true).total).toBe(1);
      render(source, 'streaming');
      render(source, 'streaming');
      expect(q('.md-streaming').firstChild).toBe(node);
      expect(node.textContent).toBe(source);
      expect(selection.toString()).toBe(start.slice(6));
      expect(selection.anchorOffset).toBe(start.length);
      expect(find(container, container, 1, true).total).toBe(2);

      render(source, status);
      expect(q('.md-streaming').firstChild).toBe(node);
      expect(selection.toString()).toBe(start.slice(6));
      expect(maybe('.turn-feed strong')).toBeNull();
      await click(q('.turn-copy-button'));
      expect(copyToClipboard).toHaveBeenCalledWith(source, expect.any(Function), expect.any(HTMLElement), { exact: true });

      select(q('.turn-bubble-text').firstChild!, 0, 3);
      expect(maybe('.md-streaming')).toBeNull();
      expect(q('.turn-feed strong').textContent).toBe('visible');
      expect(selection.toString()).toBe('Dra');
      expect(find(container, container, 1, true).total).toBe(2);
    },
  );

  it('delays just the selected diagram when a tool and another response arrive', async () => {
    const diagram = textBlock('a', 0, ['~~~mermaid', FLOW, '~~~'].join('\n'));
    renderTurn(makeTurn({ status: 'streaming', blocks: [diagram] }));
    const selection = select(q('.md-streaming').firstChild!, 3, 10);
    const blocks = [diagram, textBlock('b', 2, '**Final**')];
    const tools = [toolStep(1, 'call-1')];
    renderTurn(makeTurn({ status: 'streaming', blocks, tools }));
    expect(container.querySelectorAll('.md-streaming')).toHaveLength(2);
    renderTurn(makeTurn({ blocks, tools }));
    await flush();
    expect(q('.turn-feed strong').textContent).toBe('Final');
    expect(container.querySelectorAll('.md-streaming')).toHaveLength(1);
    expect(renderMermaidDiagram).not.toHaveBeenCalled();
    expect(selection.toString()).toBe('mermaid');
    act(() => {
      selection.removeAllRanges();
      document.dispatchEvent(new Event('selectionchange'));
    });
    await flush();
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(1);
    expect(q('[data-md-mermaid] figure').getAttribute('data-mermaid-state')).toBe('ready');
  });

  it('replaces corrected text, ignores unrelated selections and removes pending listeners on unmount', () => {
    const render = (text: string, status: TurnView['status']) =>
      renderTurn(makeTurn({ status, blocks: [textBlock('a', 0, text)] }));
    render('**first**', 'streaming');
    const original = q('.md-streaming').firstChild!;
    const selection = select(original, 2, 6);
    render('**corrected**', 'streaming');
    expect(original.isConnected).toBe(false);
    expect(selection.toString()).toBe('');

    select(q('.turn-bubble-text').firstChild!, 0, 3);
    render('**corrected**', 'completed');
    expect(maybe('.md-streaming')).toBeNull();
    expect(selection.toString()).toBe('Dra');

    render('**next**', 'streaming');
    select(q('.md-streaming').firstChild!, 2, 6);
    const add = vi.spyOn(document, 'addEventListener');
    const remove = vi.spyOn(document, 'removeEventListener');
    render('**next**', 'completed');
    const listener = add.mock.calls.find(([event]) => event === 'selectionchange')?.[1];
    expect(listener).toBeTypeOf('function');
    renderTurn(makeTurn());
    expect(remove).toHaveBeenCalledWith('selectionchange', listener);
    expect(maybe('.md-streaming')).toBeNull();
  });

  it('waits for a raw selection, then formats only completed paragraphs and preserves a later selection', async () => {
    const render = (text: string, status: TurnView['status'] = 'streaming') =>
      renderTurn(makeTurn({ status, blocks: [textBlock('a', 0, text)] }));
    const start = 'Check **first** case';
    const complete = start + '\n\nCheck _second_ case';
    const extended = complete + '\n\nThird **pending**';
    render(start);
    const raw = q('.md-streaming').firstChild!;
    const selection = select(raw, 8, 13);
    render(complete);
    expect(selection.toString()).toBe('first');
    expect(q('.md-streaming').firstChild).toBe(raw);
    expect(maybe('.md-streaming strong')).toBeNull();
    act(() => {
      selection.removeAllRanges();
      document.dispatchEvent(new Event('selectionchange'));
    });
    const first = q('.md-streaming strong');
    expect(first.textContent).toBe('first');
    expect(q('.md-streaming').lastChild).toBe(raw);
    expect(maybe('.md-streaming em')).toBeNull();
    const scan = createTranscriptScanner('Check first case');
    expect(scan(container, container, 0, true).previews[0]?.source).toBe('Reply');
    select(first.firstChild!, 5, 0);
    render(extended);
    expect(q('.md-streaming strong')).toBe(first);
    expect(selection.toString()).toBe('first');
    expect(q('.md-streaming em').textContent).toBe('second');
    expect(q('.md-streaming').lastChild?.textContent).toBe('Third **pending**');
    expect(scan(container, container, 0, true).total).toBe(1);
    render(extended, 'completed');
    expect(q('.md-streaming strong')).toBe(first);
    expect(selection.toString()).toBe('first');
    await click(q('.turn-copy-button'));
    expect(copyToClipboard).toHaveBeenCalledWith(extended, expect.any(Function), expect.any(HTMLElement), { exact: true });
    select(first.firstChild!, 1, 1);
    expect(maybe('.md-streaming')).toBeNull();
    expect(container.querySelectorAll('.turn-feed p')).toHaveLength(3);
    expect(container.querySelectorAll('.turn-feed strong')).toHaveLength(2);
    expect(scan(container, container, 0, true).total).toBe(1);
  });

  it('keeps fences and later prose raw past the safe prefix, even with a selection across both', async () => {
    const render = (text: string, status: TurnView['status'] = 'streaming') =>
      renderTurn(makeTurn({ status, blocks: [textBlock('a', 0, text)] }));
    const start = 'A **stable** paragraph\n\nWatch this.';
    const source = start + '\n\n~~~mermaid\n' + FLOW + '\n~~~\n\n**After**\n\nMore';
    render(start);
    const prefix = q('.md-streaming strong').firstChild!;
    const tail = q('.md-streaming').lastChild!;
    const selection = document.getSelection()!;
    selection.setBaseAndExtent(prefix, 2, tail, 5);
    render(source);
    expect(selection.anchorNode).toBe(prefix);
    expect(selection.focusNode).toBe(tail);
    expect(renderMermaidDiagram).not.toHaveBeenCalled();
    select(tail, 0, 0);
    expect(q('.md-streaming').lastChild?.textContent).toBe(source.slice(start.indexOf('Watch')));
    expect(container.querySelectorAll('.md-streaming strong')).toHaveLength(1);
    expect(renderMermaidDiagram).not.toHaveBeenCalled();
    render(source, 'completed');
    await flush();
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(1);
    expect(container.querySelectorAll('.turn-feed strong')).toHaveLength(2);
  });

  it('discards formatted nodes and pending state on a corrective rewrite', () => {
    const render = (text: string) =>
      renderTurn(makeTurn({ status: 'streaming', blocks: [textBlock('a', 0, text)] }));
    render('Earlier **answer**\n\nMore');
    const prior = q('.md-streaming strong');
    const selection = select(prior.firstChild!, 0, 4);
    render('Another **answer**\n\nCorrection');
    expect(selection.toString()).toBe('');
    expect(prior.isConnected).toBe(false);
    expect(q('.md-streaming strong')).not.toBe(prior);
    expect(q('.md-streaming').lastChild?.textContent).toBe('Correction');
  });
});
