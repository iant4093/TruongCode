// @vitest-environment jsdom
// T104 Mermaid DOM tests: MermaidDiagram loading/ready/error/empty/too-large
// states, exact source fallback, Dark/Light/preset theme re-render, Retry,
// MarkdownView ```mermaid fences (multiple, mixed code, per-block errors,
// XSS-safe fallback, unchanged default behavior), and FileViewer `.mmd` /
// `.mermaid` previews (Preview/Source, error, empty, truncated raw fallback,
// `.md` vs `.mdx` vs truncated Markdown, live refresh re-render).
// `renderMermaidDiagram` is mocked here; real Mermaid SVG rendering in a real
// browser is covered by the Playwright QA (and the helper pipeline tests in
// mermaid.test.ts). Lazy Shiki is stubbed so code blocks stay deterministic.
import { act, createElement, useRef, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FileViewer } from '../components/FileViewer';
import { MarkdownView } from '../components/MarkdownView';
import { MermaidDiagram } from '../components/MermaidDiagram';
import type { WorkspaceFileContent } from '../contract';
import { APPEARANCE_CHANGE_EVENT } from '../lib/preferences';
import {
  MERMAID_TRUNCATED_NOTICE,
  TRUNCATED_PREVIEW_NOTICE,
} from '../lib/filePreview';
import { FILE_STAT_POLL_MS, UPDATED_LABEL } from '../lib/fileLiveRefresh';
import type { MermaidRenderInput, RenderedMermaidDiagram } from '../lib/mermaid';

vi.mock('../contract', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../contract')>();
  return { ...actual, readWorkspaceMedia: vi.fn(), workspaceFileStat: vi.fn() };
});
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

import { readWorkspaceMedia, workspaceFileStat } from '../contract';
import { applyInlineSvgStyles, renderMermaidDiagram } from '../lib/mermaid';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const MTIME = 1_700_000_000_000;
const FLOW = 'flowchart TD\n  A[Start] --> B{Ready?}\n  B -->|Yes| C[Done]';
const SEQUENCE = 'sequenceDiagram\n  Alice->>Bob: Hello';
const BROKEN = 'flowchart TD\n  A --> --> B';

let container: HTMLDivElement;
let root: Root;
/** Default stat reported by the mocked `workspace_file_stat` poll. */
let statSize = 40;
let statMtime = MTIME;

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (reason?: unknown) => void;
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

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
    diagramType: 'flowchart-v2',
  });
}

async function flush(rounds = 8): Promise<void> {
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

function fileOf(
  name: string,
  content: string,
  overrides: Partial<WorkspaceFileContent> = {},
): WorkspaceFileContent {
  const dot = name.lastIndexOf('.');
  const extension = dot > 0 ? name.slice(dot + 1).toLowerCase() : null;
  return {
    path: name,
    name,
    dir: '',
    extension,
    language: null,
    size: content.length,
    mtime_ms: MTIME,
    truncated: false,
    binary: false,
    content,
    ...overrides,
  };
}

beforeEach(() => {
  vi.mocked(renderMermaidDiagram).mockReset();
  vi.mocked(renderMermaidDiagram).mockImplementation(resolveDefault);
  vi.mocked(applyInlineSvgStyles).mockClear();
  vi.mocked(readWorkspaceMedia).mockReset();
  vi.mocked(workspaceFileStat).mockReset();
  statSize = 40;
  statMtime = MTIME;
  vi.mocked(workspaceFileStat).mockImplementation(async (path: string) => ({
    path,
    exists: true,
    size: statSize,
    mtime_ms: statMtime,
  }));
  setAppearance('dark', 'default');
  // jsdom reports `visible` but focus consistently; pin the poll gate open.
  Object.defineProperty(document, 'visibilityState', {
    configurable: true,
    get: () => 'visible',
  });
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.clearAllMocks();
  delete document.documentElement.dataset.resolvedScheme;
  delete document.documentElement.dataset.themePreset;
});

// ---------------------------------------------------------------------------
// MermaidDiagram
// ---------------------------------------------------------------------------

describe('T104 MermaidDiagram states', () => {
  it('shows a loading state, then the sanitized SVG as a role=img figure', async () => {
    const pending = deferred<RenderedMermaidDiagram>();
    vi.mocked(renderMermaidDiagram).mockReturnValue(pending.promise);
    mount(createElement(MermaidDiagram, { code: FLOW }));
    expect(q('[data-mermaid-state="loading"]').textContent).toContain(
      'Rendering Mermaid diagram',
    );
    expect(q('[data-mermaid-state="loading"]').getAttribute('role')).toBe('status');
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(1);
    expect(vi.mocked(renderMermaidDiagram).mock.calls[0]![0]).toEqual({
      code: FLOW,
      scheme: 'dark',
      preset: 'default',
    });

    await act(async () => {
      pending.resolve({
        svg: '<svg viewBox="0 0 10 10" data-test-svg="true" role="img"><text>diagram</text></svg>',
        diagramType: 'flowchart-v2',
      });
      await Promise.resolve();
    });
    const figure = q('figure[data-mermaid-state="ready"]');
    expect(figure.getAttribute('role')).toBe('img');
    expect(figure.getAttribute('aria-label')).toBe('Mermaid diagram');
    expect(figure.getAttribute('data-mermaid-type')).toBe('flowchart-v2');
    expect(q('[data-mermaid-svg]').innerHTML).toContain('data-test-svg="true"');
    expect(q('[data-mermaid-svg] svg')).toBeTruthy();
    expect(maybe('[data-mermaid-state="loading"]')).toBeNull();
    expect(maybe('[data-mermaid-error]')).toBeNull();
  });

  it('passes the exact source string (HTML/script/quotes preserved) and the current scheme/preset', async () => {
    setAppearance('dark', 'warm');
    const code =
      'flowchart TD\n  A["<img src=x onerror=alert(1)> & \\"quotes\\""] --> B[\'single\']\n' +
      '  click A "javascript:alert(2)"\n  %% </script><script>alert(3)</script>';
    mount(createElement(MermaidDiagram, { code, label: 'Mermaid diagram: sketch.mmd' }));
    await flush();
    expect(vi.mocked(renderMermaidDiagram).mock.calls[0]![0]).toEqual({
      code,
      scheme: 'dark',
      preset: 'warm',
    });
    const figure = q('figure[data-mermaid-state="ready"]');
    expect(figure.getAttribute('aria-label')).toBe('Mermaid diagram: sketch.mmd');
    // The source string is not injected as HTML into the diagram container.
    expect(maybe('[data-mermaid-svg] img')).toBeNull();
    expect(maybe('[data-mermaid-svg] script')).toBeNull();
    expect(q('[data-mermaid-svg]').textContent).toBe('diagram');
  });

  it('stamps the page style nonce on the SVG <style> and moves inline styles into CSSOM', async () => {
    const nonceStyle = document.createElement('style');
    nonceStyle.setAttribute('nonce', 'test-nonce');
    nonceStyle.textContent = 'body{}';
    document.head.appendChild(nonceStyle);
    try {
      vi.mocked(renderMermaidDiagram).mockResolvedValueOnce({
        svg:
          '<svg viewBox="0 0 10 10" data-test-svg="true" style="max-width: 369px">' +
          '<style>#x .node rect{fill:#242424}</style>' +
          '<rect style="fill: rgb(1, 2, 3); stroke-width: 2px"></rect>' +
          '<text style="font-family: &quot;Segoe UI&quot;, sans-serif">ok</text></svg>',
        diagramType: 'flowchart-v2',
      });
      mount(createElement(MermaidDiagram, { code: FLOW }));
      await flush();
      const svg = q('[data-mermaid-svg] svg') as SVGElement;
      const styleTag = svg.querySelector('style')!;
      expect(styleTag.getAttribute('nonce')).toBe('test-nonce');
      expect(styleTag.textContent).toContain('#x .node rect');
      // The component hands the rendered canvas to the CSSOM inline-style pass.
      expect(applyInlineSvgStyles).toHaveBeenCalled();
      expect(vi.mocked(applyInlineSvgStyles).mock.calls.some(([root]) => root === q('[data-mermaid-svg]'))).toBe(true);
      const rect = svg.querySelector('rect') as SVGElement;
      expect(rect.style.getPropertyValue('fill')).toBe('rgb(1, 2, 3)');
      expect(rect.style.getPropertyValue('stroke-width')).toBe('2px');
      const text = svg.querySelector('text') as SVGElement;
      expect(text.style.getPropertyValue('font-family')).toContain('Segoe UI');
      expect(svg.style.getPropertyValue('max-width')).toBe('369px');
      // The diagram stays ready and accessible after the CSP workaround.
      expect(q('figure[data-mermaid-state="ready"]').getAttribute('aria-label')).toBe(
        'Mermaid diagram',
      );
    } finally {
      nonceStyle.remove();
    }
  });

  it('shows a friendly error + exact raw source fallback and Retry re-renders', async () => {
    const code = `${BROKEN}\n  %% <img src=x onerror=alert(1)> & "quotes"`;
    vi.mocked(renderMermaidDiagram)
      .mockRejectedValueOnce(new Error('Parse error on line 2:\n  A --> --> B\n-------^\nExpecting ...'))
      .mockImplementationOnce(resolveDefault);
    mount(createElement(MermaidDiagram, { code }));
    await flush();

    const alert = q('[data-mermaid-state="error"]');
    expect(alert.getAttribute('role')).toBe('alert');
    expect(alert.getAttribute('data-mermaid-error')).toBe('true');
    expect(q('[data-mermaid-error-message]').textContent).toBe('Parse error on line 2:');
    expect(alert.textContent).toContain('Could not render this Mermaid diagram');
    // Exact raw source fallback as a text node (markup is never parsed).
    const source = q('[data-mermaid-source]');
    expect(source.textContent).toBe(code);
    expect(source.querySelector('img')).toBeNull();
    expect(container.querySelector('img')).toBeNull();
    expect(maybe('[data-mermaid-svg]')).toBeNull();

    // Retry is available for render failures and re-runs the renderer.
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(1);
    await click(q('[data-mermaid-retry]'));
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(2);
    expect(vi.mocked(renderMermaidDiagram).mock.calls[1]![0]).toMatchObject({ code });
    expect(q('figure[data-mermaid-state="ready"]')).toBeTruthy();
    expect(maybe('[data-mermaid-error]')).toBeNull();
  });

  it('shows a dedicated message for a too-large diagram without calling Mermaid, with raw source and no Retry', async () => {
    const huge = `flowchart TD\n${'  A --> B\n'.repeat(7000)}`;
    expect(huge.length).toBeGreaterThan(50_000);
    mount(createElement(MermaidDiagram, { code: huge }));
    await flush();
    expect(renderMermaidDiagram).not.toHaveBeenCalled();
    const alert = q('[data-mermaid-state="error"]');
    expect(alert.getAttribute('role')).toBe('alert');
    expect(q('[data-mermaid-error-message]').textContent).toContain('too large to render');
    expect(q('[data-mermaid-error-message]').textContent).toContain('50,000');
    expect(q('[data-mermaid-source]').textContent).toBe(huge);
    expect(maybe('[data-mermaid-retry]')).toBeNull();
  });

  it('renders an empty state for a blank Mermaid block without loading the renderer', async () => {
    mount(createElement(MermaidDiagram, { code: '  \n\t\n' }));
    await flush();
    expect(renderMermaidDiagram).not.toHaveBeenCalled();
    expect(q('[data-mermaid-empty]').textContent).toContain('This Mermaid block is empty.');
    expect(q('[data-mermaid-state="empty"]').getAttribute('role')).toBe('status');
  });

  it('re-renders on Light/Dark and dark preset changes, but not on an unrelated appearance event', async () => {
    mount(createElement(MermaidDiagram, { code: FLOW }));
    await flush();
    expect(vi.mocked(renderMermaidDiagram).mock.calls[0]![0]).toMatchObject({
      scheme: 'dark',
      preset: 'default',
    });
    expect(q('[data-mermaid-svg] svg').getAttribute('data-scheme')).toBe('dark');

    // Same effective theme → no extra render.
    act(() => {
      window.dispatchEvent(new Event(APPEARANCE_CHANGE_EVENT));
    });
    await flush();
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(1);

    // Dark preset change → re-render with the new preset.
    setAppearance('dark', 'midnight');
    act(() => {
      window.dispatchEvent(new Event(APPEARANCE_CHANGE_EVENT));
    });
    await flush();
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(2);
    expect(vi.mocked(renderMermaidDiagram).mock.calls[1]![0]).toMatchObject({
      scheme: 'dark',
      preset: 'midnight',
    });
    expect(q('[data-mermaid-svg] svg').getAttribute('data-preset')).toBe('midnight');

    // Light switch → Mermaid default theme; loading state appears while pending.
    const pending = deferred<RenderedMermaidDiagram>();
    vi.mocked(renderMermaidDiagram).mockReturnValueOnce(pending.promise);
    setAppearance('light', 'midnight');
    act(() => {
      window.dispatchEvent(new Event(APPEARANCE_CHANGE_EVENT));
    });
    await flush();
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(3);
    expect(vi.mocked(renderMermaidDiagram).mock.calls[2]![0]).toMatchObject({
      scheme: 'light',
      preset: 'midnight',
    });
    expect(q('[data-mermaid-state="loading"]')).toBeTruthy();
    await act(async () => {
      pending.resolve({
        svg: '<svg viewBox="0 0 10 10" data-test-svg="true" data-scheme="light"><text>light</text></svg>',
        diagramType: 'flowchart-v2',
      });
      await Promise.resolve();
    });
    expect(q('[data-mermaid-svg] svg').getAttribute('data-scheme')).toBe('light');
    expect(q('figure[data-mermaid-state="ready"]').getAttribute('aria-label')).toBe(
      'Mermaid diagram',
    );
    // A preset change in Light is not an effective theme change.
    setAppearance('light', 'warm');
    act(() => {
      window.dispatchEvent(new Event(APPEARANCE_CHANGE_EVENT));
    });
    await flush();
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(3);
  });

  it('re-renders with a fresh render when the code prop changes and ignores stale completions', async () => {
    const first = deferred<RenderedMermaidDiagram>();
    const second = deferred<RenderedMermaidDiagram>();
    vi.mocked(renderMermaidDiagram)
      .mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(second.promise);
    mount(createElement(MermaidDiagram, { code: FLOW }));
    act(() => {
      root.render(createElement(MermaidDiagram, { code: SEQUENCE }));
    });
    await flush();
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(2);
    expect(vi.mocked(renderMermaidDiagram).mock.calls[1]![0]).toMatchObject({ code: SEQUENCE });
    // The stale first render resolving late must not replace the new diagram.
    await act(async () => {
      first.resolve({
        svg: '<svg data-test-svg="true" data-scheme="stale"></svg>',
        diagramType: 'flowchart-v2',
      });
      await Promise.resolve();
    });
    expect(maybe('[data-mermaid-svg]')).toBeNull();
    await act(async () => {
      second.resolve({
        svg: '<svg data-test-svg="true" data-scheme="fresh"></svg>',
        diagramType: 'sequence',
      });
      await Promise.resolve();
    });
    expect(q('[data-mermaid-svg] svg').getAttribute('data-scheme')).toBe('fresh');
    expect(q('figure[data-mermaid-state="ready"]').getAttribute('data-mermaid-type')).toBe(
      'sequence',
    );
  });

  it('does not update state after unmount and does not crash on a late rejection', async () => {
    const pending = deferred<RenderedMermaidDiagram>();
    vi.mocked(renderMermaidDiagram).mockReturnValue(pending.promise);
    mount(createElement(MermaidDiagram, { code: FLOW }));
    await flush();
    act(() => root.unmount());
    await act(async () => {
      pending.reject(new Error('late failure'));
      await Promise.resolve();
    });
    expect(container.innerHTML).toBe('');
    root = createRoot(container);
  });
});

// ---------------------------------------------------------------------------
// MarkdownView fences
// ---------------------------------------------------------------------------

function mdOf(source: string, mermaid: boolean) {
  return createElement(MarkdownView, { text: source, mermaid });
}

describe('T104 MarkdownView mermaid fences', () => {
  it('keeps ```mermaid as an ordinary code block unless `mermaid` is opted in', async () => {
    const source = '# Head\n\n```mermaid\nflowchart TD\n  A --> B\n```\n\n```js\nconst x = 1;\n```\n';
    mount(mdOf(source, false));
    await flush();
    expect(renderMermaidDiagram).not.toHaveBeenCalled();
    expect(maybe('[data-md-mermaid]')).toBeNull();
    expect(maybe('[data-mermaid-state]')).toBeNull();
    const codeBlocks = container.querySelectorAll('.md-code');
    expect(codeBlocks).toHaveLength(2);
    expect(q('.md-code[data-lang="mermaid"]').textContent).toContain('flowchart TD');
    expect(q('.md-code[data-lang="mermaid"]').textContent).toContain('A --> B');
    expect(maybe('.md-code[data-lang="js"]')).toBeTruthy();
    expect(q('h1').textContent).toBe('Head');
  });

  it('renders multiple fences as diagrams, keeps prose/links/tables and non-mermaid Shiki/plain code', async () => {
    const source = [
      '# Diagram gallery',
      '',
      'Intro with **bold** and [docs](https://example.com/docs).',
      '',
      '```mermaid',
      FLOW,
      '```',
      '',
      'Between blocks.',
      '',
      '```ts',
      'const answer = 42;',
      '```',
      '',
      '```mermaid',
      SEQUENCE,
      '```',
      '',
      '| col | val |',
      '| --- | --- |',
      '| a | 1 |',
      '',
      'Outro.',
    ].join('\n');
    mount(mdOf(source, true));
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
      expect(diagram.querySelector('figure[role="img"]')).toBeTruthy();
      expect(diagram.querySelector('figure')?.getAttribute('aria-label')).toBe('Mermaid diagram');
      expect(diagram.querySelector('[data-mermaid-svg] svg')).toBeTruthy();
    }
    expect(diagrams[0]!.querySelector('[data-mermaid-svg] svg')?.getAttribute('data-code')).toBe(
      encoded(FLOW),
    );
    expect(diagrams[1]!.querySelector('[data-mermaid-svg] svg')?.getAttribute('data-code')).toBe(
      encoded(SEQUENCE),
    );

    // Non-Mermaid code stays the existing md-code block and mermaid fences are
    // not duplicated as code blocks.
    const codeBlocks = container.querySelectorAll('.md-code');
    expect(codeBlocks).toHaveLength(1);
    expect(q('.md-code[data-lang="ts"]').textContent).toContain('const answer = 42;');
    expect(maybe('.md-code[data-lang="mermaid"]')).toBeNull();

    // The rest of the Markdown pipeline is unchanged.
    expect(q('h1').textContent).toBe('Diagram gallery');
    expect(q('strong').textContent).toBe('bold');
    expect(q('a').getAttribute('href')).toBe('https://example.com/docs');
    expect(q('table td').textContent).toBe('a');
    expect(container.querySelectorAll('[data-md-segment]').length).toBeGreaterThanOrEqual(3);
    expect(container.textContent).toContain('Between blocks.');
    expect(container.textContent).toContain('Outro.');
  });

  it('renders each failed block as its own friendly error + exact raw source fallback without breaking other blocks', async () => {
    const brokenCode = `${BROKEN}\n  %% <img src=x onerror=alert(1)> & "quotes"`;
    let brokenAttempts = 0;
    vi.mocked(renderMermaidDiagram).mockImplementation(async (input) => {
      if (input.code.includes('--> -->') && brokenAttempts === 0) {
        brokenAttempts += 1;
        throw new Error('Parse error on line 2:\n  A --> --> B\n--------^\nExpecting ...');
      }
      return resolveDefault(input);
    });
    const source = [
      '# Two diagrams',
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
    mount(mdOf(source, true));
    await flush(16);

    const diagrams = container.querySelectorAll('[data-md-mermaid]');
    expect(diagrams).toHaveLength(2);
    expect(diagrams[0]!.querySelector('figure[data-mermaid-state="ready"]')).toBeTruthy();
    const error = diagrams[1]!.querySelector('[data-mermaid-state="error"]');
    expect(error).toBeTruthy();
    expect(error?.getAttribute('role')).toBe('alert');
    expect(error?.querySelector('[data-mermaid-error-message]')?.textContent).toBe(
      'Parse error on line 2:',
    );
    expect(error?.querySelector('[data-mermaid-source]')?.textContent).toBe(brokenCode);
    // Fallback markup is text, not parsed HTML.
    expect(container.querySelector('img')).toBeNull();
    expect(container.querySelector('script')).toBeNull();
    expect(q('strong').textContent).toBe('prose');
    expect(container.textContent).toContain('Tail paragraph.');

    // Retry for the failed block resolves it in place.
    await click(diagrams[1]!.querySelector('[data-mermaid-retry]')!);
    expect(
      diagrams[1]!.querySelector('figure[data-mermaid-state="ready"]'),
    ).toBeTruthy();
  });

  it('leaves mermaid-looking text inside non-mermaid fences as code', async () => {
    const source = '```text\n```mermaid\nflowchart TD\n  A --> B\n```\n```\n';
    mount(mdOf(source, true));
    await flush();
    expect(renderMermaidDiagram).not.toHaveBeenCalled();
    expect(maybe('[data-md-mermaid]')).toBeNull();
    expect(q('.md-code[data-lang="text"]').textContent).toContain('```mermaid');
  });

  it('renders an unclosed mermaid fence (streaming/truncated) and an empty fence safely', async () => {
    mount(mdOf('# Draft\n\n```mermaid\nflowchart TD\n  A --> B\n', true));
    await flush();
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(1);
    expect(vi.mocked(renderMermaidDiagram).mock.calls[0]![0]).toMatchObject({
      code: 'flowchart TD\n  A --> B',
    });
    expect(q('h1').textContent).toBe('Draft');
    expect(q('[data-md-mermaid] figure[data-mermaid-state="ready"]')).toBeTruthy();

    act(() => root.unmount());
    root = createRoot(container);
    container.innerHTML = '';
    vi.mocked(renderMermaidDiagram).mockClear();
    mount(mdOf('```mermaid\n```\n\nAfter.', true));
    await flush();
    expect(renderMermaidDiagram).not.toHaveBeenCalled();
    expect(q('[data-mermaid-empty]')).toBeTruthy();
    expect(container.textContent).toContain('After.');
  });

  it('does not wrap Markdown when mermaid is enabled but there is no mermaid fence', async () => {
    mount(mdOf('# Plain\n\n```js\nconst x = 1;\n```\n', true));
    await flush();
    expect(renderMermaidDiagram).not.toHaveBeenCalled();
    expect(maybe('[data-md-mermaid]')).toBeNull();
    expect(maybe('[data-md-segment]')).toBeNull();
    expect(q('.md-body > h1').textContent).toBe('Plain');
    expect(maybe('.md-body > .md-code')).toBeTruthy();
  });
});

// ---------------------------------------------------------------------------
// FileViewer integration
// ---------------------------------------------------------------------------

const onOpenInEditor = vi.fn();

function Harness({ initialFile }: { initialFile: WorkspaceFileContent }) {
  const [file, setFile] = useState<WorkspaceFileContent | null>(initialFile);
  const [error, setError] = useState<string | null>(null);
  const refreshRef = useRef<(() => Promise<WorkspaceFileContent | null>) | null>(null);
  return createElement(FileViewer, {
    path: initialFile.path,
    file,
    loading: false,
    error,
    editors: [{ id: 'system', label: 'System default', available: true }],
    revealLabel: 'Reveal in Finder',
    onClose: () => undefined,
    onRetry: () => undefined,
    onRefresh: async () => {
      const next = await (refreshRef.current ? refreshRef.current() : Promise.resolve(null));
      if (next !== null) {
        setFile(next);
        setError(null);
      } else {
        setFile(null);
        setError('Could not refresh this file.');
      }
      return next;
    },
    onOpenInEditor,
    onReveal: () => undefined,
    onOpenFile: () => undefined,
  });
}

async function renderViewer(file: WorkspaceFileContent): Promise<void> {
  // Keep the stat baseline equal to the file so the poll does not auto-refresh.
  statSize = file.size;
  statMtime = file.mtime_ms;
  mount(createElement(Harness, { key: file.path, initialFile: file }));
  await flush();
}

describe('T104 FileViewer Mermaid preview', () => {
  it('previews a .mmd file as a live diagram, with Mermaid header label and Source toggle', async () => {
    const content = `${FLOW}\n`;
    await renderViewer(fileOf('flow.mmd', content, { size: content.length }));
    await flush();

    expect(q('.file-viewer-lang').textContent).toBe('Mermaid');
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(1);
    expect(vi.mocked(renderMermaidDiagram).mock.calls[0]![0]).toEqual({
      code: content,
      scheme: 'dark',
      preset: 'default',
    });
    expect(q('[data-preview-kind="mermaid"]')).toBeTruthy();
    expect(q('[data-mermaid-preview]')).toBeTruthy();
    const figure = q('[data-mermaid-preview] figure[data-mermaid-state="ready"]');
    expect(figure.getAttribute('role')).toBe('img');
    expect(figure.getAttribute('aria-label')).toBe('Mermaid diagram: flow.mmd');
    expect(q('[data-mermaid-preview] [data-mermaid-svg] svg')).toBeTruthy();
    // Preview/Source segmented control is present; Preview is selected.
    expect(q('[data-file-view-mode="preview"]').getAttribute('aria-pressed')).toBe('true');
    expect(q('[data-file-view-mode="source"]').getAttribute('aria-pressed')).toBe('false');

    // Source still shows the raw definition, line-numbered, and no diagram.
    await click(q('[data-file-view-mode="source"]'));
    expect(maybe('[data-preview-kind="mermaid"]')).toBeNull();
    expect(maybe('[data-mermaid-preview]')).toBeNull();
    const sourceLines = Array.from(container.querySelectorAll('.file-viewer-text')).map(
      (node) => node.textContent,
    );
    expect(sourceLines).toEqual(content.split('\n').slice(0, -1));
    expect(q('.file-viewer-code').textContent).toContain('flowchart TD');
    expect(q('.file-viewer-code').textContent).toContain('A[Start] --> B{Ready?}');

    // Back to Preview renders the diagram again.
    const callsBefore = vi.mocked(renderMermaidDiagram).mock.calls.length;
    await click(q('[data-file-view-mode="preview"]'));
    await flush();
    expect(q('[data-mermaid-preview] figure[data-mermaid-state="ready"]')).toBeTruthy();
    expect(vi.mocked(renderMermaidDiagram).mock.calls.length).toBe(callsBefore + 1);
  });

  it('supports the .mermaid extension and renders real state/prose-free source', async () => {
    const content = 'stateDiagram-v2\n  [*] --> Idle\n  Idle --> Busy: start\n  Busy --> [*]';
    await renderViewer(fileOf('lifecycle.mermaid', content, { size: content.length }));
    await flush();
    expect(renderMermaidDiagram).toHaveBeenCalledTimes(1);
    expect(vi.mocked(renderMermaidDiagram).mock.calls[0]![0]).toMatchObject({
      code: content,
      scheme: 'dark',
    });
    expect(q('[data-mermaid-preview] figure[role="img"]')).toBeTruthy();
  });

  it('shows a friendly error + exact raw source fallback for a broken .mmd (and Source still works)', async () => {
    const broken = `${BROKEN}\n  %% <script>alert(1)</script> & "quotes"`;
    vi.mocked(renderMermaidDiagram).mockRejectedValueOnce(
      new Error('Parse error on line 2:\n  A --> --> B\n--------^\nExpecting ...'),
    );
    await renderViewer(fileOf('broken.mmd', broken, { size: broken.length }));
    await flush();
    const error = q('[data-preview-kind="mermaid"] [data-mermaid-state="error"]');
    expect(error.getAttribute('role')).toBe('alert');
    expect(q('[data-mermaid-error-message]').textContent).toBe('Parse error on line 2:');
    expect(q('[data-mermaid-source]').textContent).toBe(broken);
    expect(container.querySelector('script')).toBeNull();
    // No diagram figure is shown while in the error state.
    expect(maybe('figure[data-mermaid-state="ready"]')).toBeNull();
    // Raw Source view is unaffected.
    await click(q('[data-file-view-mode="source"]'));
    expect(q('.file-viewer-code').textContent).toContain('A --> --> B');
  });

  it('shows the empty state for a blank .mmd without rendering', async () => {
    await renderViewer(fileOf('empty.mmd', '', { size: 0 }));
    await flush();
    expect(renderMermaidDiagram).not.toHaveBeenCalled();
    expect(q('[data-preview-empty="true"]').textContent).toContain('This file is empty.');
    expect(maybe('[data-mermaid-preview]')).toBeNull();
  });

  it('never renders a truncated .mmd: notice + raw source fallback', async () => {
    const partial = 'flowchart TD\n  A[Start] --> B[End]\n  %% cut off here';
    await renderViewer(
      fileOf('partial.mmd', partial, { truncated: true, size: 600_000 }),
    );
    await flush();
    expect(renderMermaidDiagram).not.toHaveBeenCalled();
    expect(q('[data-preview-kind="mermaid"]').getAttribute('data-mermaid-truncated')).toBe('true');
    expect(q('[data-preview-kind="mermaid"] [role="status"]').textContent).toContain(
      MERMAID_TRUNCATED_NOTICE,
    );
    expect(q('[data-mermaid-fallback]').textContent).toBe(partial);
    expect(maybe('[data-mermaid-preview]')).toBeNull();
    expect(maybe('figure[data-mermaid-state]')).toBeNull();
  });

  it('renders ```mermaid fences in a .md preview (other code unchanged) and re-renders on live refresh', async () => {
    vi.useFakeTimers();
    const disk = {
      content: `# Notes\n\n\`\`\`mermaid\n${FLOW}\n\`\`\`\n\n\`\`\`ts\nconst v = 1;\n\`\`\`\n`,
      size: 0,
      mtime_ms: MTIME,
    };
    disk.size = disk.content.length;
    vi.mocked(workspaceFileStat).mockImplementation(async (path: string) => ({
      path,
      exists: true,
      size: disk.size,
      mtime_ms: disk.mtime_ms,
    }));
    let refreshCalls = 0;
    const refresh = async () => {
      refreshCalls += 1;
      return fileOf('notes.md', disk.content, {
        size: disk.size,
        mtime_ms: disk.mtime_ms,
        language: 'Markdown',
      });
    };
    const initial = fileOf('notes.md', disk.content, {
      size: disk.size,
      mtime_ms: disk.mtime_ms,
      language: 'Markdown',
    });
    mount(createElement(HarnessWithRefresh, { initialFile: initial, refresh }));
    await flush(16);

    expect(q('h1').textContent).toBe('Notes');
    expect(q('[data-md-mermaid] figure[data-mermaid-state="ready"]')).toBeTruthy();
    expect(vi.mocked(renderMermaidDiagram)).toHaveBeenCalledTimes(1);
    expect(vi.mocked(renderMermaidDiagram).mock.calls[0]![0]).toMatchObject({ code: FLOW });
    expect(container.querySelectorAll('.md-code')).toHaveLength(1);
    expect(q('.md-code[data-lang="ts"]').textContent).toContain('const v = 1;');
    expect(refreshCalls).toBe(0);

    // Unchanged stat → no re-render.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(FILE_STAT_POLL_MS);
    });
    await flush();
    expect(refreshCalls).toBe(0);
    expect(vi.mocked(renderMermaidDiagram)).toHaveBeenCalledTimes(1);

    // The file changes on disk: the stat poll auto-refreshes the Markdown and
    // the changed Mermaid fence is re-rendered with the new source.
    const nextFlow = 'flowchart LR\n  X[One] --> Y[Two]';
    disk.content = `# Notes v2\n\n\`\`\`mermaid\n${nextFlow}\n\`\`\`\n`;
    disk.size = disk.content.length;
    disk.mtime_ms = MTIME + 5000;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(FILE_STAT_POLL_MS);
    });
    await flush(16);
    expect(refreshCalls).toBe(1);
    expect(q('h1').textContent).toBe('Notes v2');
    expect(q('[data-file-updated]').textContent).toContain(UPDATED_LABEL);
    expect(vi.mocked(renderMermaidDiagram)).toHaveBeenCalledTimes(2);
    expect(vi.mocked(renderMermaidDiagram).mock.calls[1]![0]).toMatchObject({ code: nextFlow });
    expect(q('[data-md-mermaid] figure[data-mermaid-state="ready"]')).toBeTruthy();
  });

  it('never renders Mermaid fences in .mdx or truncated Markdown (code blocks + notices instead)', async () => {
    // .mdx: the fence stays an ordinary code block, even with `mermaid`-shaped text.
    const mdx = `# Page\n\n\`\`\`mermaid\n${FLOW}\n\`\`\`\n`;
    await renderViewer(fileOf('page.mdx', mdx, { language: 'Markdown' }));
    await flush(12);
    expect(renderMermaidDiagram).not.toHaveBeenCalled();
    expect(maybe('[data-md-mermaid]')).toBeNull();
    expect(maybe('[data-mermaid-state]')).toBeNull();
    expect(q('.md-code[data-lang="mermaid"]').textContent).toContain('flowchart TD');

    act(() => root.unmount());
    root = createRoot(container);
    container.innerHTML = '';
    vi.mocked(renderMermaidDiagram).mockClear();

    // Truncated .md: the fence is not rendered as a diagram; the existing
    // truncation notice appears and the fence stays a code block.
    const md = `# Cut\n\n\`\`\`mermaid\n${FLOW}\n\`\`\`\n`;
    await renderViewer(
      fileOf('cut.md', md, { language: 'Markdown', truncated: true, size: 600_000 }),
    );
    await flush(12);
    expect(renderMermaidDiagram).not.toHaveBeenCalled();
    expect(maybe('[data-md-mermaid]')).toBeNull();
    expect(maybe('[data-mermaid-state]')).toBeNull();
    expect(q('[data-preview-kind="markdown"] [role="status"]').textContent).toContain(
      TRUNCATED_PREVIEW_NOTICE,
    );
    expect(q('.md-code[data-lang="mermaid"]').textContent).toContain('flowchart TD');
  });
});

// A FileViewer harness whose `onRefresh` delegates to a mutable disk reader.
function HarnessWithRefresh({
  initialFile,
  refresh,
}: {
  initialFile: WorkspaceFileContent;
  refresh: () => Promise<WorkspaceFileContent | null>;
}) {
  const [file, setFile] = useState<WorkspaceFileContent | null>(initialFile);
  const [error, setError] = useState<string | null>(null);
  const refreshRef = useRef(refresh);
  refreshRef.current = refresh;
  return createElement(FileViewer, {
    path: initialFile.path,
    file,
    loading: false,
    error,
    editors: [{ id: 'system', label: 'System default', available: true }],
    revealLabel: 'Reveal in Finder',
    onClose: () => undefined,
    onRetry: () => undefined,
    onRefresh: async () => {
      const next = await refreshRef.current();
      if (next !== null) {
        setFile(next);
        setError(null);
      } else {
        setFile(null);
        setError('Could not refresh this file.');
      }
      return next;
    },
    onOpenInEditor,
    onReveal: () => undefined,
    onOpenFile: () => undefined,
  });
}
