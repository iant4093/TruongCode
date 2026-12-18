// @vitest-environment jsdom
// T119 FileViewer CSV/TSV sort + filter DOM tests on the real component:
// accessible sortable headers (click + Enter/Space, aria-sort, asc → desc →
// original), live filter + counts + clear/no-results, filter-then-sort,
// Preview↔Source retention, file switch/close reset, T83 Refresh and T105
// watch refresh retention/clamp/reset, caps/notices, malformed/empty fallback,
// ragged/TSV/unicode/long/HTML-safety regressions. 940×640 and Light layout
// coverage lives in the Playwright mock-IPC QA.
import { act, createElement, useEffect, useRef, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FileViewer } from '../components/FileViewer';
import type { WorkspaceFileContent } from '../contract';
import type { WorkspaceWatchMatch } from '../lib/workspaceWatch';

vi.mock('../contract', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../contract')>();
  return { ...actual, readWorkspaceMedia: vi.fn(), workspaceFileStat: vi.fn() };
});
vi.mock('../components/MarkdownView', () => ({
  MarkdownView: ({ text }: { text: string }) => createElement('div', { 'data-md-mock': text }, text),
}));
vi.mock('../components/MermaidDiagram', () => ({
  MermaidDiagram: ({ code }: { code: string }) =>
    createElement('div', { 'data-mermaid-mock': code }, code),
}));
import { readWorkspaceMedia, workspaceFileStat } from '../contract';
import { UPDATED_LABEL } from '../lib/fileLiveRefresh';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const MTIME = 1_700_000_000_000;
const onOpenInEditor = vi.fn();

const BASIC_CSV = [
  'Name,Team,Score,City',
  'Alice,Engineering,30,Paris',
  'Bob,Sales,10,Berlin',
  'Alicia,Design,2,Lyon',
  'alice,Engineering,100,Berlin',
  'Carol,Sales,20,Berlin',
].join('\n');

// Same path after a T83 refresh: Design changed, a new "Alina" row appeared.
const UPDATED_CSV = [
  'Name,Team,Score,City',
  'Alice,Sales,30,Paris',
  'Bob,Sales,10,Berlin',
  'Alicia,Design,200,Lyon',
  'alice,Design,100,Berlin',
  'Carol,Sales,20,Berlin',
  'Alina,Design,50,Oslo',
].join('\n');

// Refresh shrank the table to two columns: the sorted Score column is gone.
const SHRUNK_CSV = [
  'Name,Team',
  'Alice,Sales',
  'Bob,Sales',
  'Alicia,Design',
  'alice,Design',
  'Carol,Sales',
  'Alina,Design',
].join('\n');

const SCORES_WITH_EMPTY = [
  'Name,Score',
  'Ada,10',
  'Ben,',
  'Cy,2',
  'Dee,10',
  'Eve,   ',
  'Fay,2',
].join('\n');

const RAGGED_CSV = 'a,b,c\n1\n2,10\n3,2\n4\n';

let container: HTMLDivElement;
let root: Root;
let pushWatch: ((event: { seq: number; kind: WorkspaceWatchMatch } | null) => void) | null = null;
let lastSeq = 0;

function fileOf(
  name: string,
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
    size: 100,
    mtime_ms: MTIME,
    truncated: false,
    binary: false,
    content: '',
    ...overrides,
  };
}

/** CSV/TSV fixture whose size/mtime match the mocked stat probe (no T83 poll). */
function csvFile(
  name: string,
  content: string,
  overrides: Partial<WorkspaceFileContent> = {},
): WorkspaceFileContent {
  return fileOf(name, { content, language: 'CSV', ...overrides });
}

interface HarnessProps {
  initialFile: WorkspaceFileContent;
  refresh?: () => Promise<WorkspaceFileContent | null>;
}

/** Minimal parent mirroring App: `onRefresh` reads disk and swaps the snapshot. */
function Harness({ initialFile, refresh }: HarnessProps) {
  const [file, setFile] = useState<WorkspaceFileContent | null>(initialFile);
  const [error, setError] = useState<string | null>(null);
  const [watchEvent, setWatchEvent] = useState<{ seq: number; kind: WorkspaceWatchMatch } | null>(
    null,
  );
  const refreshRef = useRef(refresh);
  refreshRef.current = refresh;
  pushWatch = setWatchEvent;
  // Support an in-place file switch (App remounts by path, but the viewer's
  // own reset policy must hold even when the path prop changes in place).
  useEffect(() => {
    setFile(initialFile);
    setError(null);
  }, [initialFile]);
  return createElement(FileViewer, {
    path: file?.path ?? initialFile.path,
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
    watchEvent,
    onOpenInEditor,
    onReveal: () => undefined,
    onOpenFile: () => undefined,
  });
}

async function settle(): Promise<void> {
  await act(async () => {
    for (let index = 0; index < 12; index += 1) await Promise.resolve();
  });
}

interface RenderOptions {
  refresh?: () => Promise<WorkspaceFileContent | null>;
  instanceKey?: string;
}

async function render(file: WorkspaceFileContent, options: RenderOptions = {}): Promise<void> {
  act(() => {
    root.render(
      createElement(Harness, {
        key: options.instanceKey ?? file.path,
        initialFile: file,
        refresh: options.refresh,
      }),
    );
  });
  await settle();
  await settle();
}

async function watch(kind: WorkspaceWatchMatch): Promise<void> {
  if (pushWatch === null) throw new Error('harness not mounted');
  act(() => {
    pushWatch!({ seq: (lastSeq += 1), kind });
  });
  await settle();
  await settle();
  await settle();
}

function q<T extends Element = HTMLElement>(selector: string): T {
  const node = container.querySelector<T>(selector);
  if (node === null) throw new Error(`Missing ${selector}`);
  return node;
}

function maybe<T extends Element = HTMLElement>(selector: string): T | null {
  return container.querySelector<T>(selector);
}

async function click(node: Element): Promise<void> {
  await act(async () => {
    node.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));
    await Promise.resolve();
  });
  await settle();
}

/** Real keyboard activation: focus the button and press Enter or Space. */
async function press(target: HTMLElement, key: string): Promise<void> {
  target.focus();
  await act(async () => {
    target.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
    await Promise.resolve();
  });
  await settle();
}

async function typeFilter(value: string): Promise<void> {
  const input = filterInput();
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set;
  await act(async () => {
    setter?.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
    await Promise.resolve();
  });
  await settle();
}

function filterInput(): HTMLInputElement {
  return q<HTMLInputElement>('[data-table-filter]');
}

function sortButtons(): HTMLButtonElement[] {
  return Array.from(container.querySelectorAll<HTMLButtonElement>('[data-table-sort]'));
}

function sortButton(column: number): HTMLButtonElement {
  return q<HTMLButtonElement>(`[data-table-sort="${column}"]`);
}

function ariaSorts(): (string | null)[] {
  return Array.from(container.querySelectorAll('[data-table-preview] thead th')).map((th) =>
    th.getAttribute('aria-sort'),
  );
}

function headerLabels(): string[] {
  return sortButtons().map((button) => button.textContent?.trim() ?? '');
}

function tableRows(): HTMLTableRowElement[] {
  return Array.from(container.querySelectorAll<HTMLTableRowElement>('[data-table-preview] tbody tr'));
}

function columnTexts(column = 0): string[] {
  return tableRows().map((row) => row.children[column]?.textContent ?? '');
}

function countText(): string {
  return q('[data-table-count]').textContent?.trim() ?? '';
}

function filterValue(): string {
  return filterInput().value;
}

async function refreshFromDisk(): Promise<void> {
  await click(q('[data-refresh-file]'));
  await settle();
  await settle();
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.mocked(readWorkspaceMedia).mockReset();
  vi.mocked(workspaceFileStat).mockReset();
  vi.mocked(workspaceFileStat).mockResolvedValue({
    path: 'people.csv',
    exists: true,
    size: 100,
    mtime_ms: MTIME,
  });
  onOpenInEditor.mockReset();
  lastSeq = 0;
  pushWatch = null;
  Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'visible' });
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  pushWatch = null;
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.clearAllMocks();
});

describe('T119 sortable headers, filter toolbar and T59 table baseline', () => {
  it('renders accessible sortable headers, the filter row, count and table cells', async () => {
    await render(csvFile('people.csv', BASIC_CSV));
    expect(q('[data-preview-kind="table"]')).toBeTruthy();
    expect(q('[data-table-preview]').tagName).toBe('TABLE');
    expect(headerLabels()).toEqual(['Name', 'Team', 'Score', 'City']);
    expect(sortButtons()).toHaveLength(4);
    for (const button of sortButtons()) {
      expect(button.getAttribute('type')).toBe('button');
      expect(button.className).toContain('file-preview-table-sort');
    }
    expect(sortButton(0).getAttribute('aria-label')).toBe('Sort by Name');
    expect(sortButton(2).getAttribute('aria-label')).toBe('Sort by Score');
    expect(sortButton(0).title).toBe('Sort by Name (ascending)');
    for (const th of container.querySelectorAll('[data-table-preview] thead th')) {
      expect(th.getAttribute('scope')).toBe('col');
      expect(th.getAttribute('aria-sort')).toBe('none');
    }
    expect(ariaSorts()).toEqual(['none', 'none', 'none', 'none']);
    expect(container.querySelectorAll('.file-preview-table-sort.is-active')).toHaveLength(0);

    const input = filterInput();
    expect(input.getAttribute('type')).toBe('search');
    expect(input.getAttribute('aria-label')).toBe('Filter rows');
    expect(input.placeholder).toBe('Filter rows…');
    expect(input.value).toBe('');
    expect(countText()).toBe('Showing 5 of 5 rows');
    expect(q('[data-table-count]').getAttribute('role')).toBe('status');
    expect(q('[data-table-count]').getAttribute('aria-live')).toBe('polite');
    expect(maybe('[data-table-clear]')).toBeNull();
    expect(maybe('[data-table-no-results]')).toBeNull();

    const region = q('[data-table-preview]').closest('[role="region"]');
    expect(region?.getAttribute('aria-label')).toBe('Table preview of people.csv');
    expect(region?.getAttribute('tabindex')).toBe('0');
    expect(columnTexts(0)).toEqual(['Alice', 'Bob', 'Alicia', 'alice', 'Carol']);
    expect(tableRows()[0]!.children[1]!.textContent).toBe('Engineering');
    expect(tableRows()[0]!.children[2]!.textContent).toBe('30');
    expect(q('[data-table-shape]').textContent).toBe('6 rows × 4 columns');
    expect(q('.file-preview-table-kind').textContent).toBe('CSV');
    expect(container.querySelectorAll('[data-table-preview] tbody tr')).toHaveLength(5);
    expect(container.querySelector('[data-file-viewer-mode-group]')).toBeTruthy();
  });

  it('clicking a header cycles ascending → descending → original order with aria-sort', async () => {
    await render(csvFile('people.csv', BASIC_CSV));
    const score = sortButton(2);

    await click(score);
    expect(ariaSorts()).toEqual(['none', 'none', 'ascending', 'none']);
    expect(columnTexts(0)).toEqual(['Alicia', 'Bob', 'Carol', 'Alice', 'alice']);
    expect(columnTexts(2)).toEqual(['2', '10', '20', '30', '100']);
    expect(score.getAttribute('aria-label')).toBe('Sort by Score');
    expect(score.title).toBe('Sort by Score (descending)');
    expect(score.classList.contains('is-active')).toBe(true);
    expect(sortButton(0).classList.contains('is-active')).toBe(false);
    expect(score.querySelector('.file-preview-table-sort-icon')).toBeTruthy();

    await click(sortButton(2));
    expect(ariaSorts()).toEqual(['none', 'none', 'descending', 'none']);
    expect(columnTexts(0)).toEqual(['alice', 'Alice', 'Carol', 'Bob', 'Alicia']);
    expect(columnTexts(2)).toEqual(['100', '30', '20', '10', '2']);
    expect(sortButton(2).title).toBe('Restore original row order (Score)');
    expect(sortButton(2).classList.contains('is-active')).toBe(true);

    await click(sortButton(2));
    expect(ariaSorts()).toEqual(['none', 'none', 'none', 'none']);
    expect(columnTexts(0)).toEqual(['Alice', 'Bob', 'Alicia', 'alice', 'Carol']);
    expect(columnTexts(2)).toEqual(['30', '10', '2', '100', '20']);
    expect(sortButton(2).title).toBe('Sort by Score (ascending)');
    expect(sortButton(2).classList.contains('is-active')).toBe(false);
    expect(countText()).toBe('Showing 5 of 5 rows');
  });

  it('starts a new column ascending and clears the previous column indicator', async () => {
    await render(csvFile('people.csv', BASIC_CSV));
    await click(sortButton(2));
    await click(sortButton(0));
    // Name ascending: case-insensitive stable sort (Alice before alice; Alicia next).
    expect(ariaSorts()).toEqual(['ascending', 'none', 'none', 'none']);
    expect(columnTexts(0)).toEqual(['Alice', 'alice', 'Alicia', 'Bob', 'Carol']);
    // Descending reverses groups but keeps equal cells in original row order.
    await click(sortButton(0));
    expect(ariaSorts()).toEqual(['descending', 'none', 'none', 'none']);
    expect(columnTexts(0)).toEqual(['Carol', 'Bob', 'Alicia', 'Alice', 'alice']);
    await click(sortButton(0));
    expect(ariaSorts()).toEqual(['none', 'none', 'none', 'none']);
    expect(columnTexts(0)).toEqual(['Alice', 'Bob', 'Alicia', 'alice', 'Carol']);
  });

  it('sorts with Enter and Space on a focused header (one press = one cycle step)', async () => {
    await render(csvFile('people.csv', BASIC_CSV));
    const score = sortButton(2);
    score.focus();
    expect(document.activeElement).toBe(score);

    await press(sortButton(2), 'Enter');
    expect(ariaSorts()).toEqual(['none', 'none', 'ascending', 'none']);
    expect(columnTexts(0)[0]).toBe('Alicia');

    await press(sortButton(2), ' ');
    expect(ariaSorts()).toEqual(['none', 'none', 'descending', 'none']);
    expect(columnTexts(0)[0]).toBe('alice');

    await press(sortButton(2), 'Enter');
    expect(ariaSorts()).toEqual(['none', 'none', 'none', 'none']);
    expect(columnTexts(0)).toEqual(['Alice', 'Bob', 'Alicia', 'alice', 'Carol']);

    // The cycle continues from the original-order state; Space toggles too.
    await press(sortButton(2), ' ');
    expect(ariaSorts()).toEqual(['none', 'none', 'ascending', 'none']);
  });

  it('keeps empty, whitespace-only and missing cells last with stable ties', async () => {
    await render(csvFile('scores.csv', SCORES_WITH_EMPTY));
    await click(sortButton(1));
    expect(columnTexts(0)).toEqual(['Cy', 'Fay', 'Ada', 'Dee', 'Ben', 'Eve']);
    expect(columnTexts(1)).toEqual(['2', '2', '10', '10', '', '   ']);
    await click(sortButton(1));
    expect(columnTexts(0)).toEqual(['Ada', 'Dee', 'Cy', 'Fay', 'Ben', 'Eve']);
    expect(columnTexts(1)).toEqual(['10', '10', '2', '2', '', '   ']);
    expect(ariaSorts()).toEqual(['none', 'descending']);
    expect(countText()).toBe('Showing 6 of 6 rows');
  });

  it('falls back to Column N labels and still sorts blank-header columns', async () => {
    await render(csvFile('blank-header.csv', ',Score\nB,2\nA,1\n'));
    expect(sortButtons()).toHaveLength(2);
    expect(sortButton(0).getAttribute('aria-label')).toBe('Sort by Column 1');
    expect(sortButton(0).textContent).toBe('');
    expect(sortButton(1).getAttribute('aria-label')).toBe('Sort by Score');
    await click(sortButton(0));
    expect(columnTexts(0)).toEqual(['A', 'B']);
    expect(ariaSorts()).toEqual(['ascending', 'none']);
    await click(sortButton(1));
    expect(ariaSorts()).toEqual(['none', 'ascending']);
    expect(columnTexts(1)).toEqual(['1', '2']);
  });
});

describe('T119 row filtering, counts, no-results and safe rendering', () => {
  it('filters live across columns, keeps the count current and clears via the X', async () => {
    await render(csvFile('people.csv', BASIC_CSV));
    await typeFilter('berlin');
    expect(columnTexts(0)).toEqual(['Bob', 'alice', 'Carol']);
    expect(countText()).toBe('Showing 3 of 5 rows');
    expect(filterValue()).toBe('berlin');
    expect(maybe('[data-table-clear]')).toBeTruthy();
    expect(maybe('[data-table-no-results]')).toBeNull();
    // Sortable headers stay available while filtered.
    expect(headerLabels()).toEqual(['Name', 'Team', 'Score', 'City']);

    await typeFilter('  ALICE  ');
    expect(columnTexts(0)).toEqual(['Alice', 'alice']);
    expect(countText()).toBe('Showing 2 of 5 rows');

    // Whitespace tokens are ANDed, and may match different columns.
    await typeFilter('eng berlin');
    expect(columnTexts(0)).toEqual(['alice']);
    expect(countText()).toBe('Showing 1 of 5 rows');

    await typeFilter('ali berlin');
    expect(columnTexts(0)).toEqual(['alice']);
    expect(countText()).toBe('Showing 1 of 5 rows');

    await click(q('.file-preview-table-filter [data-table-clear]'));
    expect(filterValue()).toBe('');
    expect(columnTexts(0)).toEqual(['Alice', 'Bob', 'Alicia', 'alice', 'Carol']);
    expect(countText()).toBe('Showing 5 of 5 rows');
    expect(maybe('[data-table-clear]')).toBeNull();
    expect(document.activeElement).toBe(filterInput());
  });

  it('shows No rows match “query”, keeps the count, and clears from the empty state', async () => {
    await render(csvFile('people.csv', BASIC_CSV));
    // The header word "Name" is never matched against body rows.
    await typeFilter('name');
    expect(maybe('[data-table-preview]')).toBeNull();
    const noResults = q('[data-table-no-results]');
    expect(noResults.textContent).toContain('No rows match “name”');
    expect(q('.file-preview-table-no-results-title').textContent).toBe('No rows match “name”');
    expect(countText()).toBe('Showing 0 of 5 rows');
    expect(filterValue()).toBe('name');
    // X clear and the no-results action are both present.
    expect(q('.file-preview-table-filter [data-table-clear]')).toBeTruthy();
    expect(q('[data-table-no-results] button[data-table-clear]').textContent).toBe('Clear filter');

    await click(q('[data-table-no-results] button[data-table-clear]'));
    expect(filterValue()).toBe('');
    expect(maybe('[data-table-no-results]')).toBeNull();
    expect(maybe('[data-table-preview]')).toBeTruthy();
    expect(columnTexts(0)).toEqual(['Alice', 'Bob', 'Alicia', 'alice', 'Carol']);
    expect(countText()).toBe('Showing 5 of 5 rows');
    expect(document.activeElement).toBe(filterInput());

    // Typing a query with no matches, then using the X, also restores the table.
    await typeFilter('zzz');
    expect(q('.file-preview-table-no-results-title').textContent).toBe('No rows match “zzz”');
    await click(q('.file-preview-table-filter [data-table-clear]'));
    expect(filterValue()).toBe('');
    expect(maybe('[data-table-no-results]')).toBeNull();
    expect(countText()).toBe('Showing 5 of 5 rows');
  });

  it('renders query text and cell markup as plain text (no HTML injection)', async () => {
    const xss = [
      '<script>window.__xss = 1</script>,Note',
      '<img src=x onerror="window.__xss = 2">,Safe',
      '<b>bold</b>,x',
    ].join('\n');
    await render(csvFile('xss.csv', xss));
    expect(container.querySelector('script')).toBeNull();
    expect(container.querySelector('img')).toBeNull();
    expect(container.querySelector('.file-preview-table tbody b')).toBeNull();
    expect(container.querySelectorAll('[data-table-preview] tbody tr')).toHaveLength(2);
    expect(sortButton(0).textContent).toBe('<script>window.__xss = 1</script>');
    expect(sortButton(0).getAttribute('aria-label')).toBe(
      'Sort by <script>window.__xss = 1</script>',
    );
    expect(tableRows()[0]!.children[0]!.textContent).toBe(
      '<img src=x onerror="window.__xss = 2">',
    );
    expect(tableRows()[1]!.children[0]!.textContent).toBe('<b>bold</b>');

    // Query text is plain text too; header markup is never matched as a row.
    await typeFilter('<img');
    expect(columnTexts(0)).toEqual(['<img src=x onerror="window.__xss = 2">']);
    expect(countText()).toBe('Showing 1 of 2 rows');
    expect(container.querySelector('img')).toBeNull();

    await typeFilter('<b>');
    expect(tableRows()[0]!.children[0]!.textContent).toBe('<b>bold</b>');
    expect(container.querySelector('.file-preview-table tbody b')).toBeNull();

    await typeFilter('<script>');
    expect(q('.file-preview-table-no-results-title').textContent).toBe(
      'No rows match “<script>”',
    );
    expect(container.querySelector('script')).toBeNull();

    await typeFilter('zzz<img src=x onerror=alert(1)>');
    expect(q('.file-preview-table-no-results-title').textContent).toBe(
      'No rows match “zzz<img src=x onerror=alert(1)>”',
    );
    expect(container.querySelector('img')).toBeNull();
    expect(container.querySelector('script')).toBeNull();
    expect((window as unknown as { __xss?: unknown }).__xss).toBeUndefined();
  });

  it('filters unicode, multiline and long cell values', async () => {
    const longValue = 'x'.repeat(400);
    const unicode = [
      'Name,City,Note',
      'Zoë,Zürich,"line one',
      'line two"',
      '李雷,東京,日本語',
      `Ångström,Malmö,${longValue}`,
    ].join('\n');
    await render(csvFile('unicode.csv', unicode));
    expect(columnTexts(0)).toEqual(['Zoë', '李雷', 'Ångström']);
    expect(countText()).toBe('Showing 3 of 3 rows');

    await typeFilter('ZÜRICH');
    expect(columnTexts(0)).toEqual(['Zoë']);
    expect(countText()).toBe('Showing 1 of 3 rows');

    await typeFilter('line two');
    expect(columnTexts(0)).toEqual(['Zoë']);

    await typeFilter('日本語');
    expect(columnTexts(0)).toEqual(['李雷']);

    await typeFilter(longValue);
    expect(columnTexts(0)).toEqual(['Ångström']);
    expect(tableRows()[0]!.children[2]!.textContent).toBe(longValue);
    await typeFilter('missing');
    expect(q('.file-preview-table-no-results-title').textContent).toBe('No rows match “missing”');
  });
});

describe('T119 combined filter + sort and state lifecycle', () => {
  it('filters first then sorts; clearing the filter keeps the sort active', async () => {
    await render(csvFile('people.csv', BASIC_CSV));
    await click(sortButton(2));
    expect(ariaSorts()).toEqual(['none', 'none', 'ascending', 'none']);
    await typeFilter('ali');
    expect(columnTexts(0)).toEqual(['Alicia', 'Alice', 'alice']);
    expect(countText()).toBe('Showing 3 of 5 rows');
    expect(ariaSorts()).toEqual(['none', 'none', 'ascending', 'none']);

    await click(sortButton(2));
    expect(ariaSorts()).toEqual(['none', 'none', 'descending', 'none']);
    expect(columnTexts(0)).toEqual(['alice', 'Alice', 'Alicia']);

    await typeFilter('ali berlin');
    expect(columnTexts(0)).toEqual(['alice']);
    expect(countText()).toBe('Showing 1 of 5 rows');
    expect(ariaSorts()).toEqual(['none', 'none', 'descending', 'none']);

    await click(q('.file-preview-table-filter [data-table-clear]'));
    expect(filterValue()).toBe('');
    expect(countText()).toBe('Showing 5 of 5 rows');
    // Full table stays sorted descending after the filter is cleared.
    expect(columnTexts(0)).toEqual(['alice', 'Alice', 'Carol', 'Bob', 'Alicia']);
    expect(ariaSorts()).toEqual(['none', 'none', 'descending', 'none']);

    await click(sortButton(2));
    expect(ariaSorts()).toEqual(['none', 'none', 'none', 'none']);
    expect(columnTexts(0)).toEqual(['Alice', 'Bob', 'Alicia', 'alice', 'Carol']);
  });

  it('keeps sort and filter across Preview↔Source while the viewer stays mounted', async () => {
    await render(csvFile('people.csv', BASIC_CSV));
    await click(sortButton(2));
    await typeFilter('ali');
    expect(columnTexts(0)).toEqual(['Alicia', 'Alice', 'alice']);
    expect(countText()).toBe('Showing 3 of 5 rows');

    await click(q('[data-file-view-mode="source"]'));
    expect(maybe('[data-table-preview]')).toBeNull();
    expect(maybe('[data-table-filter]')).toBeNull();
    expect(container.querySelectorAll('.file-viewer-line').length).toBe(6);
    expect(q('.file-viewer-code').textContent).toContain('Alice,Engineering,30,Paris');

    await click(q('[data-file-view-mode="preview"]'));
    expect(filterValue()).toBe('ali');
    expect(countText()).toBe('Showing 3 of 5 rows');
    expect(columnTexts(0)).toEqual(['Alicia', 'Alice', 'alice']);
    expect(ariaSorts()).toEqual(['none', 'none', 'ascending', 'none']);
    expect(sortButton(2).classList.contains('is-active')).toBe(true);
  });

  it('resets sort and filter on file switch (remount and in place) and close/reopen', async () => {
    const other = csvFile('other.csv', 'Name,Team,Score\nZed,Ops,5\nYan,Ops,2\n');
    // App remounts FileViewer by path.
    await render(csvFile('people.csv', BASIC_CSV));
    await click(sortButton(2));
    await typeFilter('ali');
    await render(other);
    expect(filterValue()).toBe('');
    expect(countText()).toBe('Showing 2 of 2 rows');
    expect(ariaSorts()).toEqual(['none', 'none', 'none']);
    expect(columnTexts(0)).toEqual(['Zed', 'Yan']);
    expect(container.querySelectorAll('.file-preview-table-sort.is-active')).toHaveLength(0);

    // In-place path change with the same component instance also resets.
    await render(csvFile('people.csv', BASIC_CSV), { instanceKey: 'stable' });
    await click(sortButton(2));
    await typeFilter('ali');
    await render(other, { instanceKey: 'stable' });
    expect(filterValue()).toBe('');
    expect(countText()).toBe('Showing 2 of 2 rows');
    expect(ariaSorts()).toEqual(['none', 'none', 'none']);
    expect(columnTexts(0)).toEqual(['Zed', 'Yan']);

    // Close (unmount) and reopen the same file: fresh sort/filter state.
    await render(csvFile('people.csv', BASIC_CSV));
    await click(sortButton(2));
    await typeFilter('berlin');
    expect(countText()).toBe('Showing 3 of 5 rows');
    await act(async () => {
      root.render(null);
      await Promise.resolve();
    });
    await settle();
    await render(csvFile('people.csv', BASIC_CSV));
    expect(filterValue()).toBe('');
    expect(countText()).toBe('Showing 5 of 5 rows');
    expect(ariaSorts()).toEqual(['none', 'none', 'none', 'none']);
    expect(columnTexts(0)).toEqual(['Alice', 'Bob', 'Alicia', 'alice', 'Carol']);
  });

  it('T83 Refresh keeps sort/filter for a valid same-path table and updates rows/counts', async () => {
    let nextRefresh: WorkspaceFileContent | null = null;
    const refresh = async () => nextRefresh;
    await render(csvFile('people.csv', BASIC_CSV), { refresh });
    await click(sortButton(2));
    await typeFilter('ali');
    expect(columnTexts(0)).toEqual(['Alicia', 'Alice', 'alice']);
    expect(countText()).toBe('Showing 3 of 5 rows');

    nextRefresh = csvFile('people.csv', UPDATED_CSV);
    await refreshFromDisk();
    expect(q('[data-file-updated]').textContent).toContain(UPDATED_LABEL);
    expect(filterValue()).toBe('ali');
    expect(countText()).toBe('Showing 4 of 6 rows');
    expect(ariaSorts()).toEqual(['none', 'none', 'ascending', 'none']);
    expect(columnTexts(0)).toEqual(['Alice', 'Alina', 'alice', 'Alicia']);
    expect(q('[data-table-shape]').textContent).toBe('7 rows × 4 columns');

    // The retained sort is still interactive after the refresh.
    await click(sortButton(2));
    expect(ariaSorts()).toEqual(['none', 'none', 'descending', 'none']);
    expect(columnTexts(0)).toEqual(['Alicia', 'alice', 'Alina', 'Alice']);
    expect(countText()).toBe('Showing 4 of 6 rows');
  });

  it('T83 Refresh clears a sort whose column disappeared, keeps the filter, and never revives the sort', async () => {
    let nextRefresh: WorkspaceFileContent | null = null;
    const refresh = async () => nextRefresh;
    await render(csvFile('people.csv', BASIC_CSV), { refresh });
    await click(sortButton(2));
    await typeFilter('ali');

    nextRefresh = csvFile('people.csv', SHRUNK_CSV);
    await refreshFromDisk();
    expect(filterValue()).toBe('ali');
    expect(countText()).toBe('Showing 4 of 6 rows');
    expect(ariaSorts()).toEqual(['none', 'none']);
    expect(container.querySelectorAll('.file-preview-table-sort.is-active')).toHaveLength(0);
    expect(columnTexts(0)).toEqual(['Alice', 'Alicia', 'alice', 'Alina']);
    expect(sortButtons()).toHaveLength(2);

    // Growing back to three columns does not resurrect the cleared sort.
    nextRefresh = csvFile('people.csv', UPDATED_CSV);
    await refreshFromDisk();
    expect(filterValue()).toBe('ali');
    expect(countText()).toBe('Showing 4 of 6 rows');
    expect(ariaSorts()).toEqual(['none', 'none', 'none', 'none']);
    expect(columnTexts(0)).toEqual(['Alice', 'Alicia', 'alice', 'Alina']);
    // A fresh header click still sorts normally.
    await click(sortButton(2));
    expect(ariaSorts()).toEqual(['none', 'none', 'ascending', 'none']);
    expect(columnTexts(0)).toEqual(['Alice', 'Alina', 'alice', 'Alicia']);
  });

  it('T83 Refresh to malformed or empty resets sort/filter; a later valid table starts clean', async () => {
    let nextRefresh: WorkspaceFileContent | null = null;
    const refresh = async () => nextRefresh;
    await render(csvFile('people.csv', BASIC_CSV), { refresh });
    await click(sortButton(2));
    await typeFilter('ali');

    nextRefresh = csvFile('people.csv', 'Name,Team,Score\n"broken,1\n');
    await refreshFromDisk();
    expect(maybe('[data-table-malformed]')).toBeTruthy();
    expect(q('[data-table-fallback]').textContent).toBe('Name,Team,Score\n"broken,1\n');
    expect(maybe('[data-table-filter]')).toBeNull();
    expect(maybe('[data-table-sort]')).toBeNull();
    expect(maybe('[data-table-count]')).toBeNull();

    // Back to a valid table: state was reset while malformed.
    nextRefresh = csvFile('people.csv', BASIC_CSV);
    await refreshFromDisk();
    expect(maybe('[data-table-preview]')).toBeTruthy();
    expect(filterValue()).toBe('');
    expect(countText()).toBe('Showing 5 of 5 rows');
    expect(ariaSorts()).toEqual(['none', 'none', 'none', 'none']);
    expect(columnTexts(0)).toEqual(['Alice', 'Bob', 'Alicia', 'alice', 'Carol']);

    await click(sortButton(2));
    await typeFilter('berlin');
    nextRefresh = csvFile('people.csv', '');
    await refreshFromDisk();
    expect(maybe('[data-table-empty]')).toBeTruthy();
    expect(q('[data-table-empty]').textContent).toContain('This file is empty.');
    expect(maybe('[data-table-filter]')).toBeNull();
    expect(maybe('[data-table-sort]')).toBeNull();

    nextRefresh = csvFile('people.csv', BASIC_CSV);
    await refreshFromDisk();
    expect(filterValue()).toBe('');
    expect(countText()).toBe('Showing 5 of 5 rows');
    expect(ariaSorts()).toEqual(['none', 'none', 'none', 'none']);
  });

  it('T83 Refresh keeps a filter that now matches nothing; clearing shows the retained sort', async () => {
    let nextRefresh: WorkspaceFileContent | null = null;
    const refresh = async () => nextRefresh;
    await render(csvFile('people.csv', BASIC_CSV), { refresh });
    await click(sortButton(2));
    await typeFilter('berlin');
    expect(countText()).toBe('Showing 3 of 5 rows');

    nextRefresh = csvFile('people.csv', 'Name,Team,Score,City\nZoe,Ops,1,Oslo\n');
    await refreshFromDisk();
    expect(filterValue()).toBe('berlin');
    expect(countText()).toBe('Showing 0 of 1 rows');
    expect(maybe('[data-table-preview]')).toBeNull();
    expect(q('.file-preview-table-no-results-title').textContent).toBe(
      'No rows match “berlin”',
    );

    await click(q('[data-table-no-results] button[data-table-clear]'));
    expect(filterValue()).toBe('');
    expect(countText()).toBe('Showing 1 of 1 rows');
    expect(columnTexts(0)).toEqual(['Zoe']);
    // The sort was retained through the refresh and the no-match state.
    expect(ariaSorts()).toEqual(['none', 'none', 'ascending', 'none']);
    expect(sortButton(2).classList.contains('is-active')).toBe(true);
  });

  it('T105 watch refresh keeps table sort/filter and re-renders the changed rows', async () => {
    const watched = [
      'Name,Team,Score,City',
      'Alice,Engineering,30,Paris',
      'Bob,Sales,50,Berlin',
      'Alicia,Design,2,Lyon',
      'alice,Engineering,100,Berlin',
      'Carol,Sales,20,Berlin',
    ].join('\n');
    let nextRefresh: WorkspaceFileContent | null = null;
    const refresh = async () => nextRefresh;
    await render(csvFile('people.csv', BASIC_CSV), { refresh });
    await click(sortButton(2));
    await typeFilter('berlin');
    expect(columnTexts(0)).toEqual(['Bob', 'Carol', 'alice']);
    expect(countText()).toBe('Showing 3 of 5 rows');

    nextRefresh = csvFile('people.csv', watched);
    await watch('changed');
    expect(vi.mocked(workspaceFileStat).mock.calls.length).toBeGreaterThan(0);
    expect(filterValue()).toBe('berlin');
    expect(countText()).toBe('Showing 3 of 5 rows');
    expect(ariaSorts()).toEqual(['none', 'none', 'ascending', 'none']);
    // Bob's score changed 10 → 50, so the retained numeric sort now puts Bob
    // between Carol (20) and alice (100).
    expect(columnTexts(0)).toEqual(['Carol', 'Bob', 'alice']);
    expect(columnTexts(2)).toEqual(['20', '50', '100']);
  });
});

describe('T119 table caps, notices and T59 preview states', () => {
  it('keeps the T59 row cap/notice; sort and filter only see the parsed 500 rows', async () => {
    const source = [
      'id,name,score',
      ...Array.from({ length: 504 }, (_, index) => `r${index + 1},Row ${index + 1},${index + 1}`),
    ].join('\n');
    await render(csvFile('cap.csv', source, { truncated: true }));
    expect(columnTexts(0)).toHaveLength(499);
    expect(countText()).toBe('Showing 499 of 499 rows');
    expect(q('[data-table-shape]').textContent).toBe('500 rows × 3 columns');
    const notices = Array.from(container.querySelectorAll('.file-viewer-notice')).map(
      (notice) => notice.textContent,
    );
    expect(notices).toEqual([
      'Showing the first 512 KiB — the preview may be incomplete.',
      'Showing the first 500 of 505 rows.',
    ]);

    // Numeric sort over 499 body rows; the header row never moves or sorts in.
    await click(sortButton(2));
    expect(columnTexts(1)[0]).toBe('Row 1');
    expect(columnTexts(1)[498]).toBe('Row 499');
    await click(sortButton(2));
    expect(columnTexts(1)[0]).toBe('Row 499');

    // Rows beyond the parsed cap are invisible to filtering too.
    await typeFilter('Row 503');
    expect(q('.file-preview-table-no-results-title').textContent).toBe(
      'No rows match “Row 503”',
    );
    expect(countText()).toBe('Showing 0 of 499 rows');
    await typeFilter('r499');
    expect(columnTexts(1)).toEqual(['Row 499']);
    expect(countText()).toBe('Showing 1 of 499 rows');
    expect(ariaSorts()).toEqual(['none', 'none', 'descending']);
    expect(container.querySelectorAll('[data-table-sort]')).toHaveLength(3);
  });

  it('keeps the T59 column cap/notice; sort and filter only see the parsed 50 columns', async () => {
    const header = Array.from({ length: 52 }, (_, column) => `c${column}`).join(',');
    const rowA = Array.from({ length: 52 }, (_, column) => `v${column}`).join(',');
    const rowB = Array.from({ length: 52 }, (_, column) => `w${column}`).join(',');
    await render(csvFile('wide.csv', `${header}\n${rowA}\n${rowB}\n`));
    expect(headerLabels()).toHaveLength(50);
    expect(headerLabels().at(-1)).toBe('c49');
    expect(q('[data-table-shape]').textContent).toBe('3 rows × 50 columns');
    expect(Array.from(container.querySelectorAll('.file-viewer-notice')).map((n) => n.textContent)).toEqual([
      'Showing the first 50 of 52 columns.',
    ]);
    expect(tableRows()[0]!.children).toHaveLength(50);
    await typeFilter('v51');
    expect(q('.file-preview-table-no-results-title').textContent).toBe('No rows match “v51”');
    await typeFilter('v49');
    expect(columnTexts(0)).toEqual(['v0']);
    expect(countText()).toBe('Showing 1 of 2 rows');
    await typeFilter('c50');
    expect(q('.file-preview-table-no-results-title').textContent).toBe('No rows match “c50”');
    await click(q('.file-preview-table-filter [data-table-clear]'));
    await click(sortButton(49));
    expect(columnTexts(49)).toEqual(['v49', 'w49']);
    expect(ariaSorts()[49]).toBe('ascending');
  });

  it('malformed CSV keeps the raw fallback and shows no sort/filter controls', async () => {
    const content = 'a,b\n"oops,1\n';
    await render(csvFile('bad.csv', content));
    expect(maybe('[data-table-malformed]')).toBeTruthy();
    expect(q('[data-table-fallback]').textContent).toBe(content);
    expect(container.querySelector('.file-viewer-notice')?.textContent).toBe(
      "This table couldn't be parsed reliably — showing the raw source instead.",
    );
    expect(maybe('[data-table-tools]')).toBeNull();
    expect(maybe('[data-table-filter]')).toBeNull();
    expect(maybe('[data-table-sort]')).toBeNull();
    expect(maybe('[data-table-count]')).toBeNull();
    expect(maybe('[data-table-preview]')).toBeNull();
    expect(maybe('[data-table-empty]')).toBeNull();
  });

  it('empty and blank-only CSV show the empty state without table tools', async () => {
    await render(csvFile('empty.csv', ''));
    expect(maybe('[data-table-empty]')).toBeTruthy();
    expect(q('[data-table-empty]').textContent).toContain('This file is empty.');
    expect(maybe('[data-table-tools]')).toBeNull();
    expect(maybe('[data-table-preview]')).toBeNull();
    expect(maybe('[data-table-count]')).toBeNull();
    expect(maybe('[data-table-sort]')).toBeNull();

    await render(csvFile('blank.csv', '\n\n'));
    expect(maybe('[data-table-empty]')).toBeTruthy();
    expect(maybe('[data-table-tools]')).toBeNull();
    expect(maybe('[data-table-preview]')).toBeNull();
  });

  it('header-only CSV keeps the header + 0 of 0 count, and querying never matches the header', async () => {
    await render(csvFile('header.csv', 'a,b\n'));
    expect(sortButtons()).toHaveLength(2);
    expect(headerLabels()).toEqual(['a', 'b']);
    expect(tableRows()).toHaveLength(0);
    expect(countText()).toBe('Showing 0 of 0 rows');
    expect(q('[data-table-shape]').textContent).toBe('1 row × 2 columns');
    expect(maybe('[data-table-empty]')).toBeNull();

    await typeFilter('a');
    expect(q('.file-preview-table-no-results-title').textContent).toBe('No rows match “a”');
    expect(countText()).toBe('Showing 0 of 0 rows');
    expect(maybe('[data-table-preview]')).toBeNull();
    await click(q('[data-table-no-results] button[data-table-clear]'));
    expect(maybe('[data-table-preview]')).toBeTruthy();
    expect(tableRows()).toHaveLength(0);
    expect(maybe('[data-table-no-results]')).toBeNull();
  });

  it('pads ragged rows and sorts/filters missing cells without crashing', async () => {
    await render(csvFile('ragged.csv', RAGGED_CSV));
    expect(tableRows()).toHaveLength(4);
    expect(tableRows()[0]!.children).toHaveLength(3);
    expect(Array.from(tableRows()[0]!.children).map((cell) => cell.textContent)).toEqual([
      '1',
      '',
      '',
    ]);
    expect(q('[data-table-shape]').textContent).toBe('5 rows × 3 columns');
    expect(countText()).toBe('Showing 4 of 4 rows');

    await click(sortButton(1));
    // Missing cells stay last in both directions; numbers 2 then 10.
    expect(columnTexts(0)).toEqual(['3', '2', '1', '4']);
    await click(sortButton(1));
    expect(columnTexts(0)).toEqual(['2', '3', '1', '4']);
    await typeFilter('10');
    expect(columnTexts(0)).toEqual(['2']);
    expect(countText()).toBe('Showing 1 of 4 rows');
    expect(tableRows()[0]!.children[2]!.textContent).toBe('');
  });

  it('renders TSV through the same sort/filter tooling with the TSV kind label', async () => {
    await render(csvFile('data.tsv', 'Name\tScore\nAda\t10\nBob\t2\n'));
    expect(q('.file-preview-table-kind').textContent).toBe('TSV');
    expect(headerLabels()).toEqual(['Name', 'Score']);
    await click(sortButton(1));
    expect(columnTexts(0)).toEqual(['Bob', 'Ada']);
    expect(columnTexts(1)).toEqual(['2', '10']);
    await typeFilter('ada');
    expect(columnTexts(0)).toEqual(['Ada']);
    expect(ariaSorts()).toEqual(['none', 'ascending']);
    await click(q('.file-preview-table-filter [data-table-clear]'));
    expect(columnTexts(0)).toEqual(['Bob', 'Ada']);
    expect(countText()).toBe('Showing 2 of 2 rows');
  });
});
