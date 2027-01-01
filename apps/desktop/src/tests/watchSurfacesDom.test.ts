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
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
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

describe('FilesPanel workspace filter', () => {
  const opened = vi.fn();
  const revealed = vi.fn();
  const closed = vi.fn();

  const input = () => q<HTMLInputElement>('[aria-label="Filter workspace files"]');
  const option = (path: string) => q('[role="option"][aria-label="' + path + '"]');
  function press(node: Element, key: string, init: KeyboardEventInit = {}) {
    const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...init });
    act(() => { node.dispatchEvent(event); });
    return event;
  }

  function render(watchTick = 0, workspacePath = '/work/demo', open = true, activePath: string | null = null) {
    act(() => {
      root.render(createElement(FilesPanel, {
        open, workspacePath, watchTick, activePath, editors: [],
        revealLabel: 'Reveal in Finder',
        onClose: closed, onOpenFile: opened, onReveal: revealed, onOpenInEditor: vi.fn(),
      }));
    });
  }

  function rowMenu(row: Element) {
    act(() => {
      row.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
    });
    const menu = getContextMenuRequest();
    if (!menu) throw new Error('Missing file actions');
    expect(menu.anchor).toBe(input());
    return menu.sections.flatMap((section) => section.items);
  }

  beforeEach(() => {
    vi.mocked(listWorkspaceTree).mockResolvedValue(listing(['src/active.ts', 'lib/nested/path.ts']));
  });
  afterEach(() => { hideContextMenu(); });

  it('reveals an offscreen source once at fractional zoom without taking focus or moving another scroller', async () => {
    render();
    await settle();
    const view = q('[data-files-tree]');
    Object.defineProperty(view, 'clientHeight', { value: 200 });
    Object.defineProperty(view, 'currentCSSZoom', { value: 1.25 });
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
      if (this === view) return new DOMRect(40, 90, 250, 250);
      return new DOMRect(40, 90 + (600 - view.scrollTop) * 1.25, 250, 25);
    });
    const editor = document.createElement('textarea');
    document.body.append(editor);
    editor.focus();
    view.scrollLeft = 21;
    render(0, '/work/demo', true, 'lib/nested/path.ts');
    await settle();
    const row = q('[data-tree-path="lib/nested/path.ts"]');
    expect(row.getAttribute('aria-selected')).toBe('true');
    expect(view.scrollTop).toBe(500);
    expect(view.scrollLeft).toBe(21);
    expect(row.tabIndex).toBe(0);
    expect(document.activeElement).toBe(editor);
    expect(Element.prototype.scrollIntoView).not.toHaveBeenCalled();
    view.scrollTop = 12;
    render(1, '/work/demo', true, 'lib/nested/path.ts');
    await settle();
    expect(view.scrollTop).toBe(12);
    view.scrollTop = 455;
    render(1, '/work/demo', true, 'src/active.ts');
    await settle();
    expect(view.scrollTop).toBe(455);
    expect(document.activeElement).toBe(editor);
    expect(opened).not.toHaveBeenCalled();
    expect(listWorkspaceTree).toHaveBeenCalledTimes(2);
  });

  it.each(['watch', 'filter', 'close', 'absent', 'duplicate', 'hidden', 'choice'])(
    'retires a pending source reveal after %s and never replays it on refresh', async reason => {
      const pending = deferred<WorkspaceTreeListing>();
      const path = 'lib/nested/path.ts';
      vi.mocked(listWorkspaceTree).mockReturnValueOnce(pending.promise);
      render(0, '/work/demo', true, path);
      const hidden = vi.spyOn(document, 'hidden', 'get');
      if (reason === 'watch') render(1, '/work/demo', true, path);
      if (reason === 'filter') inputValue(input(), 'src');
      if (reason === 'close') render(0, '/work/demo', false, path);
      if (reason === 'hidden') hidden.mockReturnValue(true);
      if (reason === 'choice') press(input(), 'ArrowDown');
      const files = reason === 'absent' ? ['src/active.ts', 'lib/sibling.ts'] :
        reason === 'duplicate' ? [path, path] : ['src/active.ts', path];
      pending.resolve(listing(files));
      await settle();
      if (reason === 'filter') {
        expect(input().value).toBe('src');
        inputValue(input(), '');
      }
      if (reason === 'hidden') hidden.mockRestore();
      render(2, '/work/demo', true, path);
      await settle();
      expect(q('[data-tree-path="lib"]').getAttribute('aria-expanded')).toBe('false');
      expect(maybe('[data-tree-path="lib/nested/path.ts"]')).toBeNull();
    },
  );

  it('waits for the current listing and follows only the new source', async () => {
    const pending = deferred<WorkspaceTreeListing>();
    vi.mocked(listWorkspaceTree).mockReturnValueOnce(pending.promise);
    render(0, '/work/demo', true, 'src/active.ts');
    render(0, '/work/demo', true, 'lib/nested/path.ts');
    pending.resolve(listing(['src/active.ts', 'lib/nested/path.ts']));
    await settle();
    expect(q('[data-tree-path="src"]').getAttribute('aria-expanded')).toBe('false');
    expect(q('[data-tree-path="lib/nested/path.ts"]').tabIndex).toBe(0);
  });

  it('keeps the local click position and a later deliberate folder collapse', async () => {
    render();
    await settle();
    await click(q('[data-tree-path="src"]'));
    const view = q('[data-files-tree]');
    Object.defineProperty(view, 'clientHeight', { value: 200 });
    view.getBoundingClientRect = () => new DOMRect(0, 0, 300, 200);
    const row = q('[data-tree-path="src/active.ts"]');
    row.getBoundingClientRect = () => new DOMRect(0, 195, 280, 28);
    view.scrollTop = 17;
    await click(row);
    expect(opened).toHaveBeenCalledWith('src/active.ts');
    input().focus();
    render(0, '/work/demo', true, 'src/active.ts');
    await settle();
    expect(view.scrollTop).toBe(17);
    expect(row.getAttribute('aria-selected')).toBe('true');
    const folder = q('[data-tree-path="src"]');
    // A row without a hit area in a measured tree cannot consume the click.
    folder.getBoundingClientRect = () => new DOMRect(0, 167, 280, 0);
    await click(folder);
    expect(folder.getAttribute('aria-expanded')).toBe('true');
    folder.getBoundingClientRect = () => new DOMRect(0, 167, 280, 28);
    await click(q('[data-tree-path="src"]'));
    expect(folder.getAttribute('aria-expanded')).toBe('false');
    render(1, '/work/demo', true, 'src/active.ts');
    await settle();
    expect(q('[data-tree-path="src"]').getAttribute('aria-expanded')).toBe('false');
    expect(view.scrollTop).toBe(17);
  });

  it('uses the ranked native index beyond the capped tree and restores expansion, scroll and focus', async () => {
    vi.mocked(listWorkspaceTree).mockResolvedValueOnce({ ...listing(['src/active.ts', 'lib/nested/path.ts']), truncated: true });
    vi.mocked(searchWorkspaceFiles).mockResolvedValue([file('outside-cap/active.ts'), file('src/active.ts')]);
    render(0, '/work/demo', true, 'src/active.ts');
    await settle();
    const tree = q('[data-files-tree]');
    await click(q('[data-tree-path="lib"]'));
    const nested = q('[data-tree-path="lib/nested"]');
    act(() => { nested.focus(); });
    tree.scrollTop = 27;
    expect(press(nested, '/').defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(input());
    expect(press(input(), '/').defaultPrevented).toBe(false);
    inputValue(input(), '  ac');
    await advance(80);
    inputValue(input(), ' active ');
    await advance(119);
    expect(searchWorkspaceFiles).not.toHaveBeenCalled();
    expect(q('.files-body').hidden).toBe(true);
    expect(q('[role="listbox"]').getAttribute('aria-busy')).toBe('true');
    await advance(1);
    expect(searchWorkspaceFiles).toHaveBeenCalledExactlyOnceWith('active', 50, {
      expectedWorkspace: '/work/demo', request: { consumer: expect.any(String), sequence: 1 },
    });
    expect(input().getAttribute('aria-activedescendant')).toBe(option('outside-cap/active.ts').id);
    expect(option('src/active.ts').getAttribute('aria-current')).toBe('true');
    expect(q('.files-filter-status').textContent).toBe('2 matches');
    press(input(), 'ArrowUp');
    expect(input().getAttribute('aria-activedescendant')).toBe(option('src/active.ts').id);
    press(input(), 'ArrowDown');
    press(input(), 'Enter', { repeat: true });
    press(input(), 'Enter', { isComposing: true });
    expect(press(input(), 'Escape', { isComposing: true }).defaultPrevented).toBe(false);
    expect(press(input(), 'Enter', { ctrlKey: true }).defaultPrevented).toBe(false);
    expect(opened).not.toHaveBeenCalled();
    press(input(), 'Enter');
    expect(opened).toHaveBeenCalledExactlyOnceWith('outside-cap/active.ts');
    expect(document.activeElement).toBe(input());
    press(input(), 'Escape');
    expect(input().value).toBe('');
    expect(maybe('[role="listbox"]')).toBeNull();
    expect(q('.files-body').hidden).toBe(false);
    expect(q('[data-files-tree]')).toBe(tree);
    expect(tree.scrollTop).toBe(27);
    expect(q('[data-tree-path="lib"]').getAttribute('aria-expanded')).toBe('true');
    expect(q('[data-tree-path="src/active.ts"]').getAttribute('aria-selected')).toBe('true');
    expect(closed).not.toHaveBeenCalled();
    press(input(), 'ArrowDown');
    expect(document.activeElement).toBe(nested);
    press(nested, '/');
    press(input(), 'Escape');
    expect(closed).toHaveBeenCalledOnce();
  });

  it('keeps prior results visible but inert during watch refresh and tracks the chosen path after reordering', async () => {
    const pending = deferred<WorkspaceFileMatch[]>();
    vi.mocked(searchWorkspaceFiles)
      .mockResolvedValueOnce([file('one.ts'), file('two.ts')])
      .mockReturnValueOnce(pending.promise);
    render();
    inputValue(input(), 'ts');
    await advance(120);
    press(input(), 'ArrowDown');
    const second = option('two.ts');
    const menu = rowMenu(second);
    await menu.find((item) => item.id === 'file-reveal')!.onSelect();
    expect(revealed).toHaveBeenCalledExactlyOnceWith('two.ts');
    hideContextMenu();
    render(1);
    expect(q('.files-filter-status').textContent).toContain('Searching');
    expect(option('two.ts')).toBe(second);
    expect(second.getAttribute('aria-disabled')).toBe('true');
    expect(input().hasAttribute('aria-activedescendant')).toBe(false);
    await advance(120);
    await click(second);
    press(input(), 'Enter');
    await menu.find((item) => item.id === 'file-open')!.onSelect();
    expect(opened).not.toHaveBeenCalled();
    pending.resolve([file('two.ts'), file('new.ts')]);
    await settle();
    expect(option('two.ts').getAttribute('aria-selected')).toBe('true');
    expect(maybe('[aria-label="one.ts"]')).toBeNull();
    await click(option('new.ts'));
    expect(opened).toHaveBeenCalledExactlyOnceWith('new.ts');
    expect(document.activeElement).toBe(input());
  });

  it('drops outdated search replies even when a query repeats and clears the selection on reset', async () => {
    const old = deferred<WorkspaceFileMatch[]>();
    const middle = deferred<WorkspaceFileMatch[]>();
    vi.mocked(searchWorkspaceFiles)
      .mockReturnValueOnce(old.promise)
      .mockReturnValueOnce(middle.promise)
      .mockResolvedValueOnce([file('new-a.ts')]);
    render();
    for (const term of ['a', 'b', 'a']) {
      inputValue(input(), term);
      await advance(120);
    }
    old.resolve([file('old-a.ts')]);
    middle.resolve([file('b.ts')]);
    await settle();
    expect(container.querySelectorAll('[role="option"]')).toHaveLength(1);
    expect(option('new-a.ts').getAttribute('aria-selected')).toBe('true');
    await click(q('[aria-label="Clear file filter"]'));
    expect(input().value).toBe('');
    expect(input().getAttribute('aria-expanded')).toBe('false');
    expect(input().hasAttribute('aria-activedescendant')).toBe(false);
    expect(document.activeElement).toBe(input());
  });

  it('discards late responses, filter text, results and stale menu actions on workspace change', async () => {
    const old = deferred<WorkspaceFileMatch[]>();
    vi.mocked(searchWorkspaceFiles)
      .mockResolvedValueOnce([file('secret.ts')])
      .mockReturnValueOnce(old.promise);
    render();
    inputValue(input(), 'secret');
    await advance(120);
    const menu = rowMenu(option('secret.ts'));
    inputValue(input(), 'next');
    expect(option('secret.ts').getAttribute('aria-disabled')).toBe('true');
    await advance(120);
    vi.mocked(listWorkspaceTree).mockResolvedValueOnce(listing(['other.ts']));
    const oldField = input();
    render(0, '/work/other');
    expect(oldField.isConnected).toBe(false);
    expect(input().value).toBe('');
    expect(container.textContent).not.toContain('secret');
    await menu.find((item) => item.id === 'file-open')!.onSelect();
    await menu.find((item) => item.id === 'file-reveal')!.onSelect();
    old.resolve([file('another-secret.ts')]);
    await advance(250);
    expect(opened).not.toHaveBeenCalled();
    expect(revealed).not.toHaveBeenCalled();
    expect(searchWorkspaceFiles).toHaveBeenCalledTimes(2);
    expect(container.textContent).not.toContain('secret');
    expect(q('[data-tree-path="other.ts"]')).toBeTruthy();
  });

  it('defers hidden-tab requests, refreshes on reopen and distinguishes no matches from a search failure', async () => {
    vi.mocked(searchWorkspaceFiles)
      .mockResolvedValueOnce([])
      .mockRejectedValueOnce(new Error('Search index unavailable'))
      .mockResolvedValueOnce([file('file.ts')]);
    render();
    inputValue(input(), '   ');
    await advance(150);
    expect(searchWorkspaceFiles).not.toHaveBeenCalled();
    inputValue(input(), 'file');
    render(1, '/work/demo', false);
    await advance(180);
    expect(searchWorkspaceFiles).not.toHaveBeenCalled();
    render(1);
    await advance(120);
    expect(input().value).toBe('file');
    expect(q('.files-filter-status').textContent).toContain('No files match');
    press(input(), 'Enter');
    expect(opened).not.toHaveBeenCalled();
    await click(q('[aria-label="Refresh files"]'));
    await advance(120);
    expect(q('[role="alert"]').textContent).toContain('Search index unavailable');
    await click(q('.files-retry'));
    await advance(120);
    expect(q('.files-filter-status').textContent).toBe('1 match');
    expect(document.activeElement).toBe(input());
    press(input(), 'Enter');
    expect(opened).toHaveBeenCalledExactlyOnceWith('file.ts');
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
