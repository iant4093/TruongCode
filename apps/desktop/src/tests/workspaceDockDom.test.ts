// @vitest-environment jsdom
// T72 DOM tests for the unified right-hand Workspace dock.
//
// A small harness mirrors App's contract: one open/tab/expanded state drives
// WorkspaceDock, and the four real tab bodies (FilesPanel, ReviewPanel,
// BrowserPanel, Inspector) are mounted inside it exactly as in the workbench.
// Covers: tablist/tab/tabpanel ARIA + only one visible panel, click + ←/→/
// Home/End keyboard switching, active-tab click semantics, close/Esc, badges
// (Review file count, Inspector dot), open-focus, Files tree → onOpenFile,
// Review source/expand/Esc order, Browser/Terminal chrome presence, and the
// separator width drag / keyboard / double-click reset / viewport clamp /
// reload persistence. Playwright mock-IPC QA covers the full App wiring,
// layout geometry, screenshots and the native-browser mock state.
import { act, createElement, useEffect, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { BrowserPanel } from '../components/BrowserPanel';
import { FilesPanel } from '../components/FilesPanel';
import { Inspector } from '../components/Inspector';
import { ReviewPanel } from '../components/ReviewPanel';
import { WorkspaceDock } from '../components/WorkspaceDock';
import {
  closeWorkspaceDock,
  openWorkspaceDockTab,
  readWorkspaceDockTab,
  setWorkspaceDockExpanded,
  toggleWorkspaceDock,
  toggleWorkspaceDockTab,
  writeWorkspaceDockTab,
  type WorkspaceDockState,
  type WorkspaceDockTab,
} from '../lib/workspaceDock';
import type { SessionReview } from '../contract';

vi.mock('../contract', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../contract')>();
  return { ...actual, reviewChanges: vi.fn(), listWorkspaceTree: vi.fn() };
});
import { listWorkspaceTree, reviewChanges } from '../contract';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const SESSION_ID = '11111111-1111-4111-8111-111111111111';

const FILES = {
  files: [
    { path: 'src/app.tsx', name: 'app.tsx', dir: 'src' },
    { path: 'src/main.ts', name: 'main.ts', dir: 'src' },
    { path: 'README.md', name: 'README.md', dir: '' },
  ],
  limit: 2000,
  truncated: false,
};

const REVIEW: SessionReview = {
  session_id: SESSION_ID,
  baseline: { snapshot_id: 'snap-1', created_at: 1_700_000_000_000, snapshots: 2 },
  files: [
    {
      path: 'src/app.tsx',
      status: 'modified',
      additions: 2,
      deletions: 1,
      diff: [
        '--- a/src/app.tsx',
        '+++ b/src/app.tsx',
        '@@ -1,2 +1,3 @@',
        '-export const dock = "old";',
        '+export const dock = "new";',
        '+export const panel = true;',
        ' export default dock;',
        '',
      ].join('\n'),
      binary: false,
      truncated: false,
    },
  ],
  totals: { files: 1, additions: 2, deletions: 1, truncated: false },
};

let container: HTMLDivElement;
let root: Root;

/** Latest state rendered by the harness + observed callbacks/opened files. */
const observed: {
  dock: WorkspaceDockState;
  closed: number;
  openedFiles: string[];
  quotes: unknown[];
} = {
  dock: { open: true, tab: 'files', expanded: false },
  closed: 0,
  openedFiles: [],
  quotes: [],
};

function Harness({ initial }: { initial: WorkspaceDockState }) {
  const [dock, setDock] = useState<WorkspaceDockState>(initial);
  const [reviewCount, setReviewCount] = useState<number | null>(null);
  observed.dock = dock;
  const close = () => {
    observed.closed += 1;
    setDock((s) => closeWorkspaceDock(s));
  };
  const openTab = (tab: WorkspaceDockTab) => setDock((s) => toggleWorkspaceDockTab(s, tab));
  const switchTab = (tab: WorkspaceDockTab) => setDock((s) => openWorkspaceDockTab(s, tab));
  const reviewOpen = dock.open && dock.tab === 'review';
  // App persists the last tab in an effect; mirror that here.
  useEffect(() => {
    writeWorkspaceDockTab(dock.tab);
  }, [dock.tab]);
  const dockChildren = [
    createElement(FilesPanel, {
      key: 'files',
      open: dock.open && dock.tab === 'files',
      workspacePath: '/work/demo',
      activePath: null,
      editors: [],
      revealLabel: 'Reveal in Finder',
      onClose: close,
      onOpenFile: (path: string) => observed.openedFiles.push(path),
      onOpenInEditor: () => undefined,
      onReveal: () => undefined,
    }),
    createElement(ReviewPanel, {
      key: 'review',
      open: reviewOpen,
      sessionId: SESSION_ID,
      refreshKey: 0,
      expanded: reviewOpen && dock.expanded,
      onExpandedChange: (next: boolean) => setDock((s) => setWorkspaceDockExpanded(s, next)),
      onCountChange: setReviewCount,
      onQuote: (draft: unknown) => observed.quotes.push(draft),
      onClose: close,
    }),
    createElement(BrowserPanel, {
      key: 'browser',
      open: dock.open && dock.tab === 'browser',
      active: false,
      onClose: close,
    }),
    createElement(Inspector, {
      key: 'inspector',
      open: dock.open && dock.tab === 'inspector',
      tool: null,
      todos: [],
      warnings: [],
      diagnostics: {},
    }),
  ];
  return createElement(
    'div',
    {
      className: `workspace-body${dock.open ? ' with-dock' : ''}${
        dock.open && dock.expanded ? ' with-dock-expanded' : ''
      }`,
    },
    createElement(
      'div',
      { className: 'workbench-shell' },
      createElement('button', { type: 'button', id: 'harness-composer' }, 'Composer'),
    ),
    createElement(
      'div',
      { className: 'harness-triggers' },
      createElement(
        'button',
        {
          type: 'button',
          id: 'harness-dock-toggle',
          onClick: () => setDock((s) => toggleWorkspaceDock(s)),
        },
        'dock toggle',
      ),
      ...(['files', 'review', 'browser', 'inspector'] as const).map((tab) =>
        createElement(
          'button',
          {
            key: tab,
            type: 'button',
            id: `harness-trigger-${tab}`,
            onClick: () => openTab(tab),
          },
          tab,
        ),
      ),
    ),
    createElement(
      WorkspaceDock,
      {
        open: dock.open,
        tab: dock.tab,
        expanded: dock.expanded,
        reviewCount,
        inspectorReady: true,
        onTabChange: switchTab,
        onClose: close,
        children: dockChildren,
      },
    ),
  );
}

async function settle(rounds = 4): Promise<void> {
  for (let i = 0; i < rounds; i += 1) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

/** Let the dock's `setTimeout(0)` focus-on-open step run. */
async function flushTimer(): Promise<void> {
  await act(async () => {
    await new Promise<void>((resolve) => {
      window.setTimeout(resolve, 0);
    });
  });
  await settle();
}

async function renderHarness(initial: WorkspaceDockState): Promise<void> {
  observed.dock = initial;
  observed.closed = 0;
  observed.openedFiles = [];
  observed.quotes = [];
  act(() => {
    root.render(createElement(Harness, { initial }));
  });
  await settle();
}

function dockEl(): HTMLElement {
  const node = container.querySelector<HTMLElement>('[data-workspace-dock]');
  if (node === null) throw new Error('Missing workspace dock');
  return node;
}

function tabButton(tab: WorkspaceDockTab): HTMLButtonElement {
  const node = container.querySelector<HTMLButtonElement>(`[data-dock-tab-button="${tab}"]`);
  if (node === null) throw new Error(`Missing dock tab button ${tab}`);
  return node;
}

function panel(tab: WorkspaceDockTab): HTMLElement {
  const node = container.querySelector<HTMLElement>(`#dock-panel-${tab}`);
  if (node === null) throw new Error(`Missing dock panel ${tab}`);
  return node;
}

function separator(): HTMLElement {
  const node = container.querySelector<HTMLElement>('[data-dock-resizer]');
  if (node === null) throw new Error('Missing dock resizer');
  return node;
}

function click(node: Element): void {
  act(() => {
    (node as HTMLElement).click();
  });
}

function press(node: Element, key: string, init: KeyboardEventInit = {}): void {
  act(() => {
    node.dispatchEvent(
      new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init }),
    );
  });
}

function pointer(target: EventTarget, type: string, init: MouseEventInit = {}): void {
  act(() => {
    target.dispatchEvent(
      new MouseEvent(type, { bubbles: true, cancelable: true, button: 0, ...init }),
    );
  });
}

function visiblePanels(): HTMLElement[] {
  return Array.from(container.querySelectorAll<HTMLElement>('[role="tabpanel"]')).filter(
    (node) => !node.hidden,
  );
}

function host(): HTMLElement {
  return container.querySelector<HTMLElement>('.workspace-body') as HTMLElement;
}

beforeEach(() => {
  vi.mocked(reviewChanges).mockReset();
  vi.mocked(reviewChanges).mockResolvedValue(REVIEW);
  vi.mocked(listWorkspaceTree).mockReset();
  vi.mocked(listWorkspaceTree).mockResolvedValue(FILES);
  window.localStorage.clear();
  Object.defineProperty(window, 'innerWidth', {
    configurable: true,
    writable: true,
    value: 1440,
  });
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  window.localStorage.clear();
  vi.clearAllMocks();
});

describe('WorkspaceDock — one panel, real tabs, real tab bodies', () => {
  it('renders a tablist/tab/tabpanel structure with only Files visible initially', async () => {
    await renderHarness({ open: true, tab: 'files', expanded: false });
    await settle();

    expect(dockEl().classList.contains('is-open')).toBe(true);
    expect(dockEl().getAttribute('data-workspace-dock')).toBe('open');
    expect(dockEl().getAttribute('data-dock-tab')).toBe('files');
    expect(dockEl().getAttribute('data-dock-expanded')).toBe('false');
    expect(host().classList.contains('with-dock')).toBe(true);
    expect(host().style.getPropertyValue('--workspace-dock-width')).toBe('520px');

    const tablist = container.querySelector('[role="tablist"]');
    expect(tablist?.getAttribute('aria-label')).toBe('Workspace dock tabs');
    const tabs = Array.from(container.querySelectorAll<HTMLButtonElement>('[role="tab"]'));
    expect(tabs.map((tab) => tab.textContent)).toEqual(['Files', 'Review', 'Browser', 'Inspector']);
    expect(tabs.map((tab) => tab.id)).toEqual([
      'dock-tab-files',
      'dock-tab-review',
      'dock-tab-browser',
      'dock-tab-inspector',
    ]);
    expect(tabs[0]?.getAttribute('aria-selected')).toBe('true');
    expect(tabs[0]?.tabIndex).toBe(0);
    expect(tabs.slice(1).every((tab) => tab.getAttribute('aria-selected') === 'false')).toBe(true);
    expect(tabs.slice(1).every((tab) => tab.tabIndex === -1)).toBe(true);
    expect(tabs.map((tab) => tab.getAttribute('aria-controls'))).toEqual([
      'dock-panel-files',
      'dock-panel-review',
      'dock-panel-browser',
      'dock-panel-inspector',
    ]);

    const panels = Array.from(container.querySelectorAll<HTMLElement>('[role="tabpanel"]'));
    expect(panels).toHaveLength(4);
    expect(panels.map((node) => node.id)).toEqual([
      'dock-panel-files',
      'dock-panel-review',
      'dock-panel-browser',
      'dock-panel-inspector',
    ]);
    expect(panels.map((node) => node.getAttribute('aria-labelledby'))).toEqual([
      'dock-tab-files',
      'dock-tab-review',
      'dock-tab-browser',
      'dock-tab-inspector',
    ]);
    expect(visiblePanels()).toEqual([panel('files')]);
    for (const tab of ['review', 'browser', 'inspector'] as const) {
      expect(panel(tab).hidden).toBe(true);
      expect(panel(tab).hasAttribute('inert')).toBe(true);
    }
    expect(panel('files').hidden).toBe(false);
    expect(panel('files').hasAttribute('inert')).toBe(false);

    // T32 tree really rendered from the (mocked) host listing.
    await settle();
    expect(listWorkspaceTree).toHaveBeenCalledTimes(1);
    expect(container.querySelectorAll('[data-tree-path]').length).toBeGreaterThan(0);
    expect(container.querySelector('[data-dock-tab-button="inspector"] [data-dock-tab-dot]')).toBeTruthy();
  });

  it('switches tabs by click (one panel at a time), loads Review + count badge, and keeps the dock open on an active-tab click', async () => {
    await renderHarness({ open: true, tab: 'files', expanded: false });

    click(tabButton('review'));
    await settle();
    expect(observed.dock).toMatchObject({ open: true, tab: 'review' });
    expect(tabButton('review').getAttribute('aria-selected')).toBe('true');
    expect(visiblePanels()).toEqual([panel('review')]);
    expect(panel('files').hidden).toBe(true);
    expect(reviewChanges).toHaveBeenCalledWith('session', null, SESSION_ID);
    await settle();
    expect(container.querySelector('[data-review-summary]')?.textContent).toBe('1 file · +2 −1');
    // The changed-file count flows to the Review tab badge.
    expect(
      container.querySelector('[data-dock-tab-button="review"] [data-dock-tab-count]')?.textContent,
    ).toBe('1');

    click(tabButton('browser'));
    expect(observed.dock.tab).toBe('browser');
    expect(visiblePanels()).toEqual([panel('browser')]);
    // Browser HTML chrome survives the tab switch (mounted, hidden while inactive).
    expect(container.querySelector('[data-browser-url]')).toBeTruthy();
    expect(container.querySelector('[data-browser-tabs]')).toBeTruthy();
    expect(container.querySelector('[data-browser-tools]')).toBeTruthy();
    expect(container.querySelector('[data-browser-find-toggle]')).toBeTruthy();

    click(tabButton('inspector'));
    expect(visiblePanels()).toEqual([panel('inspector')]);
    expect(container.querySelector('#dock-panel-inspector .inspector-body')).toBeTruthy();

    // Clicking the already-active in-dock tab never closes the dock.
    click(tabButton('inspector'));
    expect(observed.dock).toMatchObject({ open: true, tab: 'inspector' });
    expect(observed.closed).toBe(0);
    expect(dockEl().classList.contains('is-open')).toBe(true);
  });

  it('supports ArrowLeft/ArrowRight/Home/End roving focus with automatic activation', async () => {
    await renderHarness({ open: true, tab: 'files', expanded: false });

    tabButton('files').focus();
    press(tabButton('files'), 'ArrowRight');
    await settle();
    expect(observed.dock.tab).toBe('review');
    expect(document.activeElement).toBe(tabButton('review'));
    expect(tabButton('review').getAttribute('aria-selected')).toBe('true');
    expect(visiblePanels()).toEqual([panel('review')]);
    // Review does not steal focus from the tab strip.
    expect(document.activeElement).toBe(tabButton('review'));

    press(tabButton('review'), 'ArrowRight');
    await settle();
    expect(observed.dock.tab).toBe('browser');
    expect(document.activeElement).toBe(tabButton('browser'));

    press(tabButton('browser'), 'End');
    await settle();
    expect(observed.dock.tab).toBe('inspector');
    expect(document.activeElement).toBe(tabButton('inspector'));

    press(tabButton('inspector'), 'ArrowRight');
    await settle();
    expect(observed.dock.tab).toBe('files');
    expect(document.activeElement).toBe(tabButton('files'));

    press(tabButton('files'), 'ArrowLeft');
    await settle();
    expect(observed.dock.tab).toBe('inspector');
    expect(document.activeElement).toBe(tabButton('inspector'));

    press(tabButton('inspector'), 'Home');
    await settle();
    expect(observed.dock.tab).toBe('files');
    expect(document.activeElement).toBe(tabButton('files'));
    expect(visiblePanels()).toEqual([panel('files')]);
  });

  it('closes via the header X / Esc, remembers the tab, and reopens from a trigger with focus on the active tab', async () => {
    await renderHarness({ open: true, tab: 'files', expanded: false });
    click(tabButton('review'));
    await settle();
    expect(observed.dock.tab).toBe('review');

    // Header X closes the dock and reports it to the shell.
    click(container.querySelector('[data-dock-close]') as HTMLElement);
    expect(observed.dock).toMatchObject({ open: false, tab: 'review', expanded: false });
    expect(observed.closed).toBe(1);
    expect(dockEl().getAttribute('data-workspace-dock')).toBe('closed');
    expect(visiblePanels()).toEqual([]);
    expect(host().classList.contains('with-dock')).toBe(false);

    // Dock toggle / trigger reopens the remembered tab (not Files) and focuses it.
    click(container.querySelector('#harness-trigger-review') as HTMLElement);
    await flushTimer();
    expect(observed.dock).toMatchObject({ open: true, tab: 'review' });
    expect(visiblePanels()).toEqual([panel('review')]);
    expect(document.activeElement).toBe(tabButton('review'));

    // Esc on a dock tab closes the whole dock (and restores the remembered tab).
    press(tabButton('review'), 'Escape');
    expect(observed.dock).toMatchObject({ open: false, tab: 'review', expanded: false });
    expect(observed.closed).toBe(2);
    expect(visiblePanels()).toEqual([]);

    // A different trigger opens that tab directly and moves focus to it.
    click(container.querySelector('#harness-trigger-browser') as HTMLElement);
    await flushTimer();
    expect(observed.dock).toMatchObject({ open: true, tab: 'browser' });
    expect(document.activeElement).toBe(tabButton('browser'));
    expect(visiblePanels()).toEqual([panel('browser')]);
  });

  it('Files tree → onOpenFile and Review Expand / Esc order through the real dock', async () => {
    await renderHarness({ open: true, tab: 'files', expanded: false });
    await settle();
    const fileRow = container.querySelector<HTMLElement>('[data-tree-path="README.md"]');
    if (fileRow === null) throw new Error('Missing Files row');
    click(fileRow);
    expect(observed.openedFiles).toEqual(['README.md']);

    click(tabButton('review'));
    await settle();
    const expand = (): HTMLButtonElement =>
      container.querySelector<HTMLButtonElement>('[data-testid="review-expand-action"]') as HTMLButtonElement;

    click(expand());
    await settle();
    expect(observed.dock.expanded).toBe(true);
    expect(dockEl().classList.contains('is-expanded')).toBe(true);
    expect(dockEl().getAttribute('data-dock-expanded')).toBe('true');
    expect(host().classList.contains('with-dock-expanded')).toBe(true);
    expect(expand().getAttribute('aria-label')).toBe('Restore review');
    expect(expand().getAttribute('aria-pressed')).toBe('true');

    // First Esc: restore, do not close.
    press(expand(), 'Escape');
    await settle();
    expect(observed.dock).toMatchObject({ open: true, tab: 'review', expanded: false });
    expect(observed.closed).toBe(0);
    expect(dockEl().classList.contains('is-expanded')).toBe(false);
    expect(host().classList.contains('with-dock-expanded')).toBe(false);
    expect(expand().getAttribute('aria-label')).toBe('Expand review');

    // Second Esc: closes the dock.
    press(expand(), 'Escape');
    await settle();
    expect(observed.dock.open).toBe(false);
    expect(observed.closed).toBe(1);

    // Reopen Review, expand, then switch tabs → expansion resets.
    click(container.querySelector('#harness-trigger-review') as HTMLElement);
    await flushTimer();
    await settle();
    click(expand());
    await settle();
    expect(observed.dock.expanded).toBe(true);
    click(tabButton('browser'));
    await settle();
    expect(observed.dock).toMatchObject({ open: true, tab: 'browser', expanded: false });
    expect(dockEl().classList.contains('is-expanded')).toBe(false);
    expect(host().classList.contains('with-dock-expanded')).toBe(false);
  });

  it('Review source switching still fetches the chosen source inside the Review tab', async () => {
    await renderHarness({ open: true, tab: 'files', expanded: false });
    click(tabButton('review'));
    await settle();
    const uncommitted = container.querySelector<HTMLButtonElement>('[data-review-source="uncommitted"]');
    if (uncommitted === null) throw new Error('Missing uncommitted source');
    expect(uncommitted.disabled).toBe(false);
    click(uncommitted);
    await settle();
    expect(reviewChanges).toHaveBeenLastCalledWith('uncommitted', null, SESSION_ID);
    expect(observed.dock.tab).toBe('review');
    expect(visiblePanels()).toEqual([panel('review')]);
  });
});

describe('WorkspaceDock — resizable, persisted width + separator keyboard', () => {
  it('defaults to 520px, exposes separator semantics and writes the CSS var', async () => {
    await renderHarness({ open: true, tab: 'files', expanded: false });
    const sep = separator();
    expect(sep.getAttribute('role')).toBe('separator');
    expect(sep.getAttribute('aria-orientation')).toBe('vertical');
    expect(sep.getAttribute('aria-label')).toBe('Resize workspace dock');
    expect(sep.getAttribute('aria-valuemin')).toBe('360');
    expect(sep.getAttribute('aria-valuemax')).toBe('720');
    expect(sep.getAttribute('aria-valuenow')).toBe('520');
    expect(sep.getAttribute('aria-valuetext')).toBe('520 pixels');
    expect(sep.tabIndex).toBe(0);
    expect(host().style.getPropertyValue('--workspace-dock-width')).toBe('520px');
    expect(window.localStorage.getItem('truongcode.ui.workspaceDockWidth.v1')).toBeNull();
  });

  it('drags the left edge with pointer events, clamps, and persists on pointer-up', async () => {
    await renderHarness({ open: true, tab: 'files', expanded: false });
    const sep = separator();
    pointer(sep, 'pointerdown', { clientX: 1000 });
    expect(host().classList.contains('is-dock-resizing')).toBe(true);

    pointer(window, 'pointermove', { clientX: 900 });
    expect(sep.getAttribute('aria-valuenow')).toBe('620');
    expect(host().style.getPropertyValue('--workspace-dock-width')).toBe('620px');
    // Not persisted mid-drag (only on commit).
    expect(window.localStorage.getItem('truongcode.ui.workspaceDockWidth.v1')).toBeNull();

    // Past the max (720 at 1440) clamps while dragging.
    pointer(window, 'pointermove', { clientX: -5000 });
    expect(sep.getAttribute('aria-valuenow')).toBe('720');
    // Past the min (360) clamps.
    pointer(window, 'pointermove', { clientX: 5000 });
    expect(sep.getAttribute('aria-valuenow')).toBe('360');

    pointer(window, 'pointermove', { clientX: 880 });
    expect(sep.getAttribute('aria-valuenow')).toBe('640');
    pointer(window, 'pointerup');
    expect(host().classList.contains('is-dock-resizing')).toBe(false);
    expect(sep.getAttribute('aria-valuenow')).toBe('640');
    expect(window.localStorage.getItem('truongcode.ui.workspaceDockWidth.v1')).toBe('640');
  });

  it('supports keyboard resizing (←/→, Shift, Home/End), double-click reset and reload persistence', async () => {
    await renderHarness({ open: true, tab: 'files', expanded: false });
    const sep = separator();
    sep.focus();
    press(sep, 'ArrowLeft');
    expect(sep.getAttribute('aria-valuenow')).toBe('544');
    expect(window.localStorage.getItem('truongcode.ui.workspaceDockWidth.v1')).toBe('544');
    press(sep, 'ArrowRight');
    expect(sep.getAttribute('aria-valuenow')).toBe('520');
    press(sep, 'ArrowRight', { shiftKey: true });
    expect(sep.getAttribute('aria-valuenow')).toBe('456');
    press(sep, 'Home');
    expect(sep.getAttribute('aria-valuenow')).toBe('360');
    press(sep, 'ArrowRight');
    expect(sep.getAttribute('aria-valuenow')).toBe('360');
    press(sep, 'End');
    expect(sep.getAttribute('aria-valuenow')).toBe('720');
    expect(window.localStorage.getItem('truongcode.ui.workspaceDockWidth.v1')).toBe('720');
    // Non-resize keys are ignored (no preventDefault / no change).
    press(sep, 'Enter');
    expect(sep.getAttribute('aria-valuenow')).toBe('720');

    // Already at the viewport max: ArrowLeft cannot grow past 720.
    press(sep, 'ArrowLeft');
    expect(sep.getAttribute('aria-valuenow')).toBe('720');

    // Double-click resets to the 520 default and persists it.
    act(() => {
      sep.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, cancelable: true }));
    });
    expect(sep.getAttribute('aria-valuenow')).toBe('520');
    expect(window.localStorage.getItem('truongcode.ui.workspaceDockWidth.v1')).toBe('520');

    // Set 610, unmount and remount (simulated reload) → width restored.
    press(sep, 'ArrowLeft');
    press(sep, 'ArrowLeft');
    expect(sep.getAttribute('aria-valuenow')).toBe('568');
    act(() => root.unmount());
    root = createRoot(container);
    await renderHarness({ open: true, tab: 'files', expanded: false });
    expect(separator().getAttribute('aria-valuenow')).toBe('568');
    expect(host().style.getPropertyValue('--workspace-dock-width')).toBe('568px');
  });

  it('clamps the effective width to the viewport budget and recovers when the window grows', async () => {
    window.localStorage.setItem('truongcode.ui.workspaceDockWidth.v1', '700');
    Object.defineProperty(window, 'innerWidth', { configurable: true, writable: true, value: 1280 });
    await renderHarness({ open: true, tab: 'files', expanded: false });
    expect(separator().getAttribute('aria-valuemax')).toBe('560');
    expect(separator().getAttribute('aria-valuenow')).toBe('560');
    expect(host().style.getPropertyValue('--workspace-dock-width')).toBe('560px');

    // Window grows → the stored 700 preference comes back without overwriting it.
    act(() => {
      Object.defineProperty(window, 'innerWidth', { configurable: true, writable: true, value: 1440 });
      window.dispatchEvent(new Event('resize'));
    });
    await settle();
    expect(separator().getAttribute('aria-valuemax')).toBe('720');
    expect(separator().getAttribute('aria-valuenow')).toBe('700');
    expect(window.localStorage.getItem('truongcode.ui.workspaceDockWidth.v1')).toBe('700');

    // 940×640 is a full-width overlay: resizer hidden by CSS, effective width ≤ 860 cap.
    act(() => {
      Object.defineProperty(window, 'innerWidth', { configurable: true, writable: true, value: 940 });
      window.dispatchEvent(new Event('resize'));
    });
    await settle();
    expect(separator().getAttribute('aria-valuemax')).toBe('860');
    expect(separator().getAttribute('aria-valuenow')).toBe('700');
  });

  it('clamps garbage / out-of-range persisted widths on load', async () => {
    window.localStorage.setItem('truongcode.ui.workspaceDockWidth.v1', '9999');
    await renderHarness({ open: true, tab: 'files', expanded: false });
    expect(separator().getAttribute('aria-valuenow')).toBe('720');

    act(() => root.unmount());
    root = createRoot(container);
    window.localStorage.setItem('truongcode.ui.workspaceDockWidth.v1', 'nonsense');
    await renderHarness({ open: true, tab: 'files', expanded: false });
    expect(separator().getAttribute('aria-valuenow')).toBe('520');

    act(() => root.unmount());
    root = createRoot(container);
    window.localStorage.setItem('truongcode.ui.workspaceDockWidth.v1', '15');
    await renderHarness({ open: true, tab: 'files', expanded: false });
    expect(separator().getAttribute('aria-valuenow')).toBe('360');
  });

  it('keeps the last tab remembered in localStorage across reloads and reopens it from the dock toggle', async () => {
    await renderHarness({ open: true, tab: 'files', expanded: false });
    click(tabButton('browser'));
    await settle();
    expect(window.localStorage.getItem('truongcode.ui.workspaceDockTab.v1')).toBe('browser');
    act(() => root.unmount());
    root = createRoot(container);

    // A fresh mount is closed with the persisted last tab remembered; the
    // single dock toggle reopens the remembered Browser tab.
    const storedTab = readWorkspaceDockTab();
    expect(storedTab).toBe('browser');
    await renderHarness({ open: false, tab: storedTab, expanded: false });
    expect(dockEl().getAttribute('data-workspace-dock')).toBe('closed');
    expect(visiblePanels()).toEqual([]);
    click(container.querySelector('#harness-dock-toggle') as HTMLElement);
    await flushTimer();
    expect(observed.dock).toMatchObject({ open: true, tab: 'browser' });
    expect(document.activeElement).toBe(tabButton('browser'));
  });
});
