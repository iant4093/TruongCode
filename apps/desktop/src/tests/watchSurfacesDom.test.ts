// @vitest-environment jsdom
// T105 DOM tests for the non-FileViewer filesystem-watch surfaces:
//  * FilesPanel refetches `list_workspace_tree` when App bumps `watchTick`,
//    in place: rows stay mounted while the refresh is in flight, expanded
//    directories + active row survive, new files appear and the count updates;
//    closed panels ignore the tick and reload on open.
//  * QuickOpen re-runs its workspace search when `watchTick` bumps (empty query
//    index immediately, typed query after the 120 ms debounce, query kept).
//  * CommandPalette re-runs its Files-section search for a non-empty query when
//    `watchTick` bumps (query kept, rows refreshed).
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { CommandPalette } from '../components/CommandPalette';
import { FilesPanel } from '../components/FilesPanel';
import { QuickOpen } from '../components/QuickOpen';
import type { WorkspaceFileMatch, WorkspaceTreeListing } from '../contract';
import { PALETTE_FILE_DEBOUNCE_MS, PALETTE_FILE_LIMIT } from '../lib/palette';

vi.mock('../contract', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../contract')>();
  return { ...actual, listWorkspaceTree: vi.fn(), searchWorkspaceFiles: vi.fn() };
});
import { listWorkspaceTree, searchWorkspaceFiles } from '../contract';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function file(path: string): WorkspaceFileMatch {
  const slash = path.lastIndexOf('/');
  return {
    path,
    name: slash >= 0 ? path.slice(slash + 1) : path,
    dir: slash >= 0 ? path.slice(0, slash) : '',
  };
}

function listing(paths: string[]): WorkspaceTreeListing {
  return { files: paths.map(file), limit: 2000, truncated: false };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

async function settle(): Promise<void> {
  await act(async () => {
    for (let index = 0; index < 8; index += 1) await Promise.resolve();
  });
}

async function advance(ms: number): Promise<void> {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
  await settle();
}

function inputValue(input: HTMLInputElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set;
  act(() => {
    setter?.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

let container: HTMLDivElement;
let root: Root;

beforeEach(() => {
  vi.useFakeTimers();
  Element.prototype.scrollIntoView = vi.fn();
  vi.mocked(listWorkspaceTree).mockReset();
  vi.mocked(searchWorkspaceFiles).mockReset();
  document.body.innerHTML = '';
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  document.body.innerHTML = '';
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.clearAllMocks();
});

function q<T extends Element = HTMLElement>(selector: string): T {
  const node = container.querySelector<T>(selector);
  if (node === null) throw new Error(`Missing ${selector}`);
  return node;
}

function maybe<T extends Element = HTMLElement>(selector: string): T | null {
  return container.querySelector<T>(selector);
}

async function click(node: Element): Promise<void> {
  act(() => {
    node.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));
  });
  await settle();
}

describe('T105 FilesPanel watch refresh', () => {
  let openedPaths: string[];
  let onOpenFile: (path: string) => void;

  beforeEach(() => {
    openedPaths = [];
    onOpenFile = (path: string) => {
      openedPaths.push(path);
    };
  });

  function renderFiles(watchTick: number, open = true): void {
    act(() => {
      root.render(
        createElement(FilesPanel, {
          open,
          workspacePath: '/work/demo',
          activePath: null,
          watchTick,
          editors: [],
          revealLabel: 'Reveal in Finder',
          onClose: () => undefined,
          onOpenFile,
          onOpenInEditor: () => undefined,
          onReveal: () => undefined,
        }),
      );
    });
  }

  it('refetches in place on watchTick, preserving expansion, active row and the mounted tree', async () => {
    vi.mocked(listWorkspaceTree).mockResolvedValueOnce(
      listing(['README.md', 'src/app.tsx', 'src/main.ts']),
    );
    renderFiles(0);
    await settle();
    expect(listWorkspaceTree).toHaveBeenCalledTimes(1);
    expect(q('[data-tree-path="src"]').getAttribute('data-tree-expanded')).toBe('false');
    expect(maybe('[data-tree-path="src/app.tsx"]')).toBeNull();

    // Expand `src`, then make `src/main.ts` the active row via a click (also
    // calls onOpenFile, exactly as the real Files tab does).
    await click(q('[data-tree-path="src"]'));
    expect(q('[data-tree-path="src"]').getAttribute('data-tree-expanded')).toBe('true');
    await click(q('[data-tree-path="src/main.ts"]'));
    expect(openedPaths).toEqual(['src/main.ts']);
    const treeBefore = q('[data-files-tree]');
    expect(q('[data-tree-path="src/main.ts"]').className).toContain('is-active');

    // A watch tick arrives while the tree is open: the second fetch is still
    // pending, so the old rows must stay mounted (no spinner, no collapse).
    const next = deferred<WorkspaceTreeListing>();
    vi.mocked(listWorkspaceTree).mockReturnValueOnce(next.promise);
    renderFiles(1);
    await settle();
    expect(listWorkspaceTree).toHaveBeenCalledTimes(2);
    expect(q('[data-files-tree]').getAttribute('aria-busy')).toBe('true');
    expect(q('[data-files-tree]')).toBe(treeBefore);
    expect(q('[data-tree-path="src/app.tsx"]')).toBeTruthy();
    expect(q('[data-tree-path="src"]').getAttribute('data-tree-expanded')).toBe('true');
    expect(q('[data-tree-path="src/main.ts"]').className).toContain('is-active');

    // The refreshed listing adds files under the still-expanded `src` and a
    // new top-level directory; active row, expansion and DOM node survive.
    next.resolve(
      listing(['README.md', 'src/app.tsx', 'src/main.ts', 'src/watched.ts', 'docs/new.md']),
    );
    await settle();
    expect(q('[data-files-tree]').getAttribute('aria-busy')).toBe('false');
    expect(q('[data-files-tree]')).toBe(treeBefore);
    expect(q('[data-tree-path="src/watched.ts"]')).toBeTruthy();
    expect(q('[data-tree-path="docs"]')).toBeTruthy();
    expect(q('[data-tree-path="src/main.ts"]').className).toContain('is-active');
    expect(q('[data-files-count]').textContent).toBe('5 files');
  });

  it('ignores watch ticks while the panel is closed and reloads on open', async () => {
    vi.mocked(listWorkspaceTree).mockResolvedValue(listing(['README.md']));
    renderFiles(0, true);
    await settle();
    expect(listWorkspaceTree).toHaveBeenCalledTimes(1);

    renderFiles(1, false);
    await settle();
    expect(listWorkspaceTree).toHaveBeenCalledTimes(1);

    vi.mocked(listWorkspaceTree).mockResolvedValueOnce(listing(['README.md', 'fresh.md']));
    renderFiles(1, true);
    await settle();
    expect(listWorkspaceTree).toHaveBeenCalledTimes(2);
    expect(q('[data-tree-path="fresh.md"]')).toBeTruthy();
  });

  it('a failed watch refresh falls back to the existing error + Retry state', async () => {
    vi.mocked(listWorkspaceTree)
      .mockResolvedValueOnce(listing(['README.md']))
      .mockRejectedValueOnce(new Error('listing exploded'))
      .mockResolvedValueOnce(listing(['README.md', 'recovered.md']));
    renderFiles(0);
    await settle();
    expect(q('[data-tree-path="README.md"]')).toBeTruthy();

    renderFiles(1);
    await settle();
    expect(container.textContent).toContain('Could not load files');
    expect(container.textContent).toContain('listing exploded');
    // Retry uses the existing refresh path.
    await click(q('.files-retry'));
    await settle();
    expect(listWorkspaceTree).toHaveBeenCalledTimes(3);
    expect(q('[data-tree-path="recovered.md"]')).toBeTruthy();
  });
});

describe('T105 QuickOpen watch refresh', () => {
  interface QuickHarness {
    rerender: (watchTick: number) => void;
  }

  function renderQuick(watchTick = 0): QuickHarness {
    const onDismiss = vi.fn();
    const onChoose = vi.fn();
    const render = (tick: number) => {
      act(() => {
        root.render(
          createElement(QuickOpen, {
            watchTick: tick,
            onDismiss,
            onChoose,
            editors: [],
            revealLabel: 'Reveal in Finder',
            onOpenInEditor: () => undefined,
            onReveal: () => undefined,
          }),
        );
      });
    };
    render(watchTick);
    return { rerender: render };
  }

  it('refetches the open index on watchTick while the query stays, and follows a typed query', async () => {
    vi.mocked(searchWorkspaceFiles)
      .mockResolvedValueOnce([file('src/app.ts')])
      .mockResolvedValueOnce([file('src/app.ts'), file('src/watched.ts')])
      .mockResolvedValueOnce([file('src/app.ts'), file('src/watched.ts')])
      .mockResolvedValueOnce([file('src/app.ts'), file('src/watched.ts'), file('src/app.test.ts')]);

    renderQuick(0);
    await advance(0);
    expect(searchWorkspaceFiles).toHaveBeenCalledTimes(1);
    expect(searchWorkspaceFiles).toHaveBeenLastCalledWith('', 50);
    expect(q('[data-path="src/app.ts"]')).toBeTruthy();
    expect(maybe('[data-path="src/watched.ts"]')).toBeNull();

    // Empty-query index refresh: immediate (0 ms) with the query preserved.
    const first = renderQuick(1);
    await advance(0);
    expect(searchWorkspaceFiles).toHaveBeenCalledTimes(2);
    expect(searchWorkspaceFiles).toHaveBeenLastCalledWith('', 50);
    expect(q('[data-path="src/watched.ts"]')).toBeTruthy();
    const input = q<HTMLInputElement>('.quick-open-input');
    expect(input.value).toBe('');

    // Typed query: the watch tick re-runs the debounced search with the query.
    inputValue(input, 'app');
    await advance(120);
    expect(searchWorkspaceFiles).toHaveBeenCalledTimes(3);
    expect(searchWorkspaceFiles).toHaveBeenLastCalledWith('app', 50);
    first.rerender(2);
    await advance(120);
    expect(searchWorkspaceFiles).toHaveBeenCalledTimes(4);
    expect(searchWorkspaceFiles).toHaveBeenLastCalledWith('app', 50);
    expect(q<HTMLInputElement>('.quick-open-input').value).toBe('app');
    expect(q('[data-path="src/app.test.ts"]')).toBeTruthy();
  });
});

describe('T105 CommandPalette Files watch refresh', () => {
  it('re-runs the non-empty Files search on watchTick with the query preserved', async () => {
    // The mock is supplied through the prop; keep a stable reference for
    // assertions by reading the calls from a shared spy.
    const calls: Array<[string, number]> = [];
    const searchFiles = vi.fn(async (query: string, limit: number): Promise<WorkspaceFileMatch[]> => {
      calls.push([query, limit]);
      return calls.length >= 3
        ? [file('src/app.ts'), file('src/app.watched.ts')]
        : [file('src/app.ts')];
    });
    const render = (tick: number) => {
      act(() => {
        root.render(
          createElement(CommandPalette, {
            watchTick: tick,
            commands: [],
            sessions: [],
            pinnedIds: [],
            onDismiss: () => undefined,
            onCommand: () => undefined,
            onOpenSession: () => undefined,
            onOpenFile: () => undefined,
            searchFiles,
          }),
        );
      });
    };
    render(0);
    const input = q<HTMLInputElement>('.palette-search-input');
    inputValue(input, 'app');
    await advance(PALETTE_FILE_DEBOUNCE_MS);
    expect(searchFiles).toHaveBeenCalledTimes(1);
    expect(searchFiles).toHaveBeenLastCalledWith('app', PALETTE_FILE_LIMIT);
    expect(q('[data-path="src/app.ts"]')).toBeTruthy();
    expect(maybe('[data-path="src/app.watched.ts"]')).toBeNull();

    // Watch tick while open: the typed query is re-searched and new rows appear.
    render(1);
    await advance(PALETTE_FILE_DEBOUNCE_MS);
    expect(searchFiles).toHaveBeenCalledTimes(2);
    expect(searchFiles).toHaveBeenLastCalledWith('app', PALETTE_FILE_LIMIT);
    expect(q<HTMLInputElement>('.palette-search-input').value).toBe('app');

    render(2);
    await advance(PALETTE_FILE_DEBOUNCE_MS);
    expect(searchFiles).toHaveBeenCalledTimes(3);
    expect(q('[data-path="src/app.watched.ts"]')).toBeTruthy();
    expect(q<HTMLInputElement>('.palette-search-input').value).toBe('app');
    expect(calls.every(([query]) => query === 'app')).toBe(true);
  });
});
