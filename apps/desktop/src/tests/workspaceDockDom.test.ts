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
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from 'vitest';
import { FILE_TABS_KEY, loadFileTabs } from '../lib/fileTabs';
import { App } from '../App';
import type { TerminalPanelProps } from '../components/TerminalPanel';
import { terminalQuoteDraft } from '../lib/messageQuotes';
import { getContextMenuRequest } from '../components/ContextMenu';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';
import { PROJECT_NAMES_KEY } from '../lib/projectNames';
import { paletteSettings } from '../lib/settingsSearch';
import {
  CHILD_SESSION_ID, SESSION_ID_2, assistantMessage, session, snapshot, toolCallPart, toolMessage, toolResultPart, userMessage,
} from './fixtures';
import { BrowserPanel } from '../components/BrowserHost';
import { FilesPanel } from '../components/FilesPanel';
import { Inspector } from '../components/Inspector';
import { ReviewPanel } from '../components/ReviewPanel';
import { WorkspaceDock } from '../components/WorkspaceDock';
import {
  MIN_TREE_PREVIEW_WIDTH,
  closeWorkspaceDock,
  openWorkspaceDockTab,
  readChatDocks,
  readWorkspaceDockTab,
  setWorkspaceDockExpanded,
  toggleWorkspaceDock,
  toggleWorkspaceDockTab,
  writeChatDocks,
  writeWorkspaceDockTab,
  writeWorkspaceDockWidth,
  type WorkspaceDockState,
  type WorkspaceDockTab,
} from '../lib/workspaceDock';
import type { AgentEvent, PendingQuestion, ProjectDto, SessionReview } from '../contract';

const native = vi.hoisted(() => ({
  invoke: vi.fn(),
  terminalQuote: undefined as TerminalPanelProps['onQuote'],
  question: null as null | ((event: { payload: PendingQuestion }) => void),
  agent: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: native.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: (event: { payload: AgentEvent | PendingQuestion }) => void) => {
    if (name === 'question-asked') native.question = receive;
    if (name === 'agent-event') native.agent = receive;
    return () => {
      if (name === 'question-asked' && native.question === receive) native.question = null;
      if (name === 'agent-event' && native.agent === receive) native.agent = null;
    };
  },
}));
vi.mock('../components/TerminalPanel', () => ({
  TerminalPanel: ({ open, visible, onConnected, onQuote }: TerminalPanelProps) => {
    useEffect(() => {
      if (open && visible) onConnected?.();
    }, [open, visible, onConnected]);
    useEffect(() => {
      native.terminalQuote = open && visible ? onQuote : undefined;
      return () => { native.terminalQuote = undefined; };
    }, [open, visible, onQuote]);
    return null;
  },
}));
vi.mock('../contract', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../contract')>();
  return { ...actual, reviewChanges: vi.fn(), listWorkspaceTree: vi.fn(),
    pickWorkspaceFile: vi.fn(), workspaceRelativePath: vi.fn() };
});
import { listWorkspaceTree, pickWorkspaceFile, reviewChanges, workspaceRelativePath } from '../contract';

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

function Harness({ initial, workspacePath = '/work/demo' }: { initial: WorkspaceDockState; workspacePath?: string }) {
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
      workspacePath,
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

describe('App remembers safe panels only with explicit per-chat recall', () => {
  const originalScroll = Element.prototype.scrollIntoView;
  const workspace = '/work/demo';
  const fresh = '44444444-4444-4444-8444-444444444444';
  const roots = [session(), session({ id: SESSION_ID_2, title: 'Second chat' })];
  const child = session({ id: CHILD_SESSION_ID, parent_id: SESSION_ID, title: 'Worker' });
  const element = (selector: string) => container.querySelector<HTMLElement>(selector)!;
  const activate = (selector: string) => act(async () => element(selector).click());
  const choose = (id: string) => activate('.session-row[data-session-id="' + id + '"]');
  const state = () => [dockEl().dataset.workspaceDock, dockEl().dataset.dockTab, dockEl().dataset.dockExpanded];
  const shortcut = (key: string, code: string) => act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { key, code, ctrlKey: true, bubbles: true, cancelable: true }));
  });

  beforeEach(() => {
    vi.stubGlobal('matchMedia', () => ({
      matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn(),
    }));
    Element.prototype.scrollIntoView = vi.fn();
    vi.mocked(reviewChanges).mockImplementation(async (_source, _base, id) => ({
      ...REVIEW, session_id: id ?? SESSION_ID,
      files: [{ ...REVIEW.files[0]!, path: id === SESSION_ID_2 ? 'src/second.ts' : 'src/first.ts' }],
    }));
  });
  afterEach(() => {
    Element.prototype.scrollIntoView = originalScroll;
    vi.unstubAllGlobals();
  });

  async function mount(enabled: boolean, initial: string | null = SESSION_ID, createdWorkspace = workspace,
    keymapOverrides?: Record<string, string[]>, projects: ProjectDto[] = [], messages?: ReturnType<typeof snapshot>['messages'],
    running = false) {
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ rememberChatPanels: enabled, keymapOverrides }));
    function display(id: string | null) {
      const active = [...roots, child].find((row) => row.id === id) ?? null;
      return snapshot({
        session: active, sessions: [...roots, child], workspace_path: workspace,
        ...(running ? { busy: true, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID] } : {}),
        messages: active?.id === SESSION_ID && messages ? messages
          : active ? [userMessage('request', 'Inspect this file', 1, active.id)] : [],
      });
    }
    let shown = display(initial);
    native.invoke.mockReset().mockImplementation(async (name: string, args: { sessionId: string }) => {
      switch (name) {
        case 'bootstrap': return shown;
        case 'load_session':
        case 'open_session_anywhere':
          shown = display(args.sessionId);
          return shown;
        case 'send_prompt': return { session_id: fresh, created_workspace: createdWorkspace };
        case 'get_home_overview': return { workspace_path: workspace, projects, sessions: [] };
        case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
        case 'list_projects': return projects;
        case 'list_empty_sessions':
        case 'pending_questions':
        case 'pending_secret_requests': return [];
        default: throw new Error('Unexpected request ' + name);
      }
    });
    await act(async () => root.render(createElement(App)));
    await act(async () => { await vi.dynamicImportSettled(); });
  }

  function responsiveDock() {
    vi.stubGlobal('matchMedia', (query: string) => ({
      matches: query === '(max-width: 1100px)' && window.innerWidth <= 1100,
      addEventListener: vi.fn(), removeEventListener: vi.fn(),
    }));
    return (width: number) => act(async () => {
      window.innerWidth = width;
      window.dispatchEvent(new Event('resize'));
    });
  }

  const typeDraft = (field: HTMLTextAreaElement, text: string) => act(async () => {
    field.focus();
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, text);
    field.dispatchEvent(new Event('input', { bubbles: true }));
  });

  it.each(['accept', 'alias', 'removed', 'replaced', 'collision'])(
    'checks the project switcher listing and local name before completing a project reference (%s)', async reason => {
      const path = '/secret-location/hidden-basename';
      const projects = [workspace, path].map((path, index) => ({
        path, name: index ? 'Original label' : 'This project', session_count: 2, updated_at: 1,
      }));
      const names = (alias: string) => localStorage.setItem(PROJECT_NAMES_KEY,
        JSON.stringify([[path, alias], ['/absent', 'Atlas missing']]));
      names('Atlas client');
      await mount(false, SESSION_ID, workspace, undefined, projects);
      const input = element('.composer-input') as HTMLTextAreaElement;
      await typeDraft(input, 'Compare @atlas');
      await settle();
      const row = element('.composer-popup [data-mention-kind="project"]');
      expect(row.getAttribute('aria-label')).toBe('Project “Atlas client”');
      expect(element('.composer-popup').innerHTML).not.toMatch(/secret-location|hidden-basename|Original label|Atlas missing/);
      if (reason === 'removed') projects.pop();
      if (reason === 'replaced') projects[1] = { ...projects[1]!, path: '/different', name: 'Atlas client' };
      if (reason === 'collision') projects.push({ ...projects[1]!, path: '/different', name: 'ATLAS CLIENT' });
      if (reason === 'alias') {
        names('Atlas renamed');
        act(() => { window.dispatchEvent(new StorageEvent('storage', { key: PROJECT_NAMES_KEY })); });
        expect(input.hasAttribute('aria-activedescendant')).toBe(false);
      }
      const before = native.invoke.mock.calls.length;
      press(input, 'Enter');
      expect(input.value).toBe(reason === 'accept' ? 'Compare Project “Atlas client” ' : 'Compare @atlas');
      expect(native.invoke.mock.calls.slice(before)).toEqual([]);
      expect(document.activeElement).toBe(input);
      expect(vi.mocked(listWorkspaceTree)).not.toHaveBeenCalled();
    });

  async function previewTree(width = MIN_TREE_PREVIEW_WIDTH, holdFirst = false) {
    const resize = responsiveDock();
    writeWorkspaceDockWidth(width);
    await mount(false);
    const normal = native.invoke.getMockImplementation()!;
    const reads: string[] = [];
    let release!: () => void;
    native.invoke.mockImplementation(async (name, args) => {
      if (name !== 'read_workspace_file') return normal(name, args);
      reads.push(args.path);
      if (reads.length === 1 && holdFirst) await new Promise<void>(resolve => { release = resolve; });
      const file = FILES.files.find(row => row.path === args.path)!;
      const content = 'preview ' + file.path;
      return { ...file, content, size: content.length, binary: false, truncated: false, mtime_ms: 1,
        extension: file.name.split('.').pop(), language: 'TypeScript',
        copy_ticket: '88888888-1111-4111-8111-111111111111' };
    });
    await activate('.dock-trigger[aria-label="Open Files tab"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    await activate('[data-tree-path="src"]');
    const first = element('[data-tree-path="src/app.tsx"]');
    const second = element('[data-tree-path="src/main.ts"]');
    act(() => first.focus());
    press(first, 'Enter', { altKey: true });
    await settle();
    await act(async () => { await vi.dynamicImportSettled(); });
    return { first, second, reads, resize, resolve: () => act(async () => release()) };
  }

  it('repeats tree navigation without activating a stale, composing or held key', async () => {
    const { first, second, reads, resize } = await previewTree();
    expect(document.activeElement).toBe(first);
    press(first, 'ArrowDown', { repeat: true });
    expect(document.activeElement).toBe(second);
    press(second, 'ArrowUp', { keyCode: 229 });
    press(first, 'Enter');
    press(second, ' ', { repeat: true });
    expect(document.activeElement).toBe(second);
    await resize(1359);
    expect(document.activeElement).toBe(tabButton('files'));
    press(second, 'Enter');
    await resize(1360);
    expect(document.activeElement).toBe(tabButton('files'));
    expect(element('.file-viewer-layer')).toBeNull();
    expect(reads).toEqual(['src/app.tsx']);
    act(() => second.focus());
    press(second, 'ArrowUp', { repeat: true });
    expect(document.activeElement).toBe(first);
    press(first, 'ArrowDown', { repeat: true });
    press(second, 'Enter', { altKey: true });
    await settle();
    expect(reads).toEqual(['src/app.tsx', 'src/main.ts']);
    expect(document.activeElement).toBe(second);
  });

  async function filterPreviewTree() {
    const normal = native.invoke.getMockImplementation()!;
    let acknowledge!: () => void;
    const searched = new Promise<void>(resolve => { acknowledge = resolve; });
    native.invoke.mockImplementation(async (name, args) => {
      if (name !== 'search_workspace_files') return normal(name, args);
      acknowledge();
      return FILES.files.slice(0, 2);
    });
    const field = element('.files-filter input') as HTMLInputElement;
    act(() => {
      field.focus();
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, 'src');
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await act(async () => { await searched; });
    return field;
  }

  it('steps through filtered sources with one temporary tab and keeps the live field focused', async () => {
    const { reads } = await previewTree();
    const field = await filterPreviewTree();
    press(field, 'ArrowDown');
    press(field, 'Enter', { altKey: true });
    await settle();
    const current = () => element('[data-filter-path][aria-current="true"]')?.dataset.filterPath;
    expect(current()).toBe('src/main.ts');
    expect(document.activeElement).toBe(field);
    const first = element('[data-filter-path="src/app.tsx"] [data-files-preview]');
    click(first);
    await settle();
    expect(current()).toBe('src/app.tsx');
    expect(element('.source-snapshot-title strong').textContent).toBe(current());
    expect(document.activeElement).toBe(field);
    expect(container.querySelectorAll('.dock-file-tab[data-temporary]')).toHaveLength(1);
    expect(element('.file-viewer-layer')).toBeNull();
    expect(reads).toEqual(['src/app.tsx', 'src/main.ts', 'src/app.tsx']);
  });

  it('retains a filtered preview and its exact active path when an older tree read finishes', async () => {
    const { reads, resolve } = await previewTree(MIN_TREE_PREVIEW_WIDTH, true);
    const field = await filterPreviewTree();
    press(field, 'ArrowDown');
    const option = element('[data-filter-path="src/main.ts"]');
    expect(option.getAttribute('aria-selected')).toBe('true');
    press(field, 'F10', { shiftKey: true });
    click(document.querySelector('[data-menu-item="file-preview-source"]')!);
    await settle();
    await act(async () => { await vi.dynamicImportSettled(); });
    await resolve();
    expect(element('#dock-files-tree').hidden).toBe(false);
    expect(element('.files-filter input')).toBe(field);
    expect(field.value).toBe('src');
    expect(option.getAttribute('aria-current')).toBe('true');
    expect(element('.source-snapshot .file-viewer-code').textContent).toContain('preview src/main.ts');
    expect(reads).toEqual(['src/app.tsx', 'src/main.ts']);
    expect(container.querySelectorAll('.dock-file-tab[data-temporary]')).toHaveLength(1);
    await activate('.source-snapshot [aria-label="Show file tree"]');
    expect(element('[data-filter-path="src/main.ts"]')).toBe(option);
    expect(option.getAttribute('aria-selected')).toBe('true');
    expect(option.hasAttribute('aria-current')).toBe(false);
    expect(document.activeElement).toBe(tabButton('files'));
    expect(listWorkspaceTree).toHaveBeenCalledTimes(1);
  });

  it.each([false, true])('discards tree focus on a real workspace change and back, hidden first: %s', async hidden => {
    const initial = { open: true, tab: 'files' as const, expanded: false };
    await renderHarness(initial);
    await activate('[data-tree-path="src"]');
    const first = element('[data-tree-path="src/app.tsx"]');
    act(() => first.focus());
    let finish!: (value: typeof FILES) => void;
    vi.mocked(listWorkspaceTree).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    await activate('[aria-label="Refresh files"]');
    expect(document.activeElement).toBe(first);
    if (hidden) await activate('#dock-tab-inspector');
    const changeRoot = (workspacePath: string) => act(async () => root.render(createElement(Harness, { initial, workspacePath })));
    await changeRoot('/work/elsewhere');
    expect(first.isConnected).toBe(false);
    if (hidden) await activate('#dock-tab-files');
    expect(element('[data-tree-path="src"]').getAttribute('aria-expanded')).toBe('false');
    await changeRoot(workspace);
    await activate('[data-tree-path="src"]');
    const current = element('[data-tree-path="src/app.tsx"]');
    expect(current).not.toBe(first);
    act(() => current.focus());
    await act(async () => finish({ ...FILES, files: FILES.files.slice(1) }));
    expect(document.activeElement).toBe(current);
    expect(current.isConnected).toBe(true);
    expect(vi.mocked(listWorkspaceTree).mock.calls.map(([, path]) => path))
      .toEqual([workspace, workspace, '/work/elsewhere', workspace]);
    expect(observed.openedFiles).toEqual([]);
  });

  it.each(['same chat', 'new sibling', 'different chat', 'parked tree'])(
    'keeps delayed tree focus with its current dock owner: %s', async reason => {
      const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
      onTestFinished(() => { focus.mockRestore(); });
      const { first, reads, resize } = await previewTree();
      let finish!: (value: typeof FILES) => void;
      vi.mocked(listWorkspaceTree).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
      await activate('#dock-files-tree [aria-label="Refresh files"]');
      expect(document.activeElement).toBe(first);
      if (reason === 'different chat') await choose(SESSION_ID_2);
      if (reason === 'parked tree') await resize(1359);
      const owner = document.activeElement;
      const files = reason === 'new sibling' ? [{ path: 'src/fresh.ts', dir: 'src', name: 'fresh.ts' }] : FILES.files.slice(1);
      await act(async () => finish({ ...FILES, files }));
      // A closed panel can retain the same workspace's tree. A root change
      // must discard it. In either case the old reply must have no effect.
      if (reason === 'different chat') {
        expect(first.isConnected).toBe(true);
        expect(first.closest('[hidden]')).toBe(panel('files'));
        expect(owner).not.toBe(first);
      } else expect(first.isConnected).toBe(false);
      if (reason === 'same chat') {
        const next = element('[data-tree-path="src/main.ts"]');
        expect(document.activeElement).toBe(next);
        press(next, 'ArrowUp');
        expect(document.activeElement).toBe(element('[data-tree-path="src"]'));
      } else if (reason === 'new sibling') {
        const parent = element('[data-tree-path="src"]');
        expect(document.activeElement).toBe(parent);
        press(parent, 'ArrowDown');
        expect(document.activeElement).toBe(element('[data-tree-path="src/fresh.ts"]'));
      } else expect(document.activeElement).toBe(owner);
      if (reason === 'parked tree') {
        await resize(1360);
        expect(document.activeElement).toBe(tabButton('files'));
      }
      expect(reads).toEqual(['src/app.tsx']);
      expect(listWorkspaceTree).toHaveBeenCalledTimes(2);
      expect(native.invoke.mock.calls.some(([name]) => ['send_prompt', 'reply_permission'].includes(name))).toBe(false);
    },
  );

  it('keeps one tree and file strip at the wide boundary, parks without reading and returns to the newer row', async () => {
    const { first, second, reads, resize } = await previewTree();
    expect(visiblePanels()).toEqual([panel('files')]);
    expect(container.querySelectorAll('#dock-panel-files')).toHaveLength(1);
    expect(container.querySelectorAll('.dock-file-strip')).toHaveLength(1);
    expect(element('#dock-files-tree').getAttribute('role')).toBe('region');
    expect(first.getAttribute('aria-selected')).toBe('true');
    expect(document.activeElement).toBe(first);
    press(first, 'ArrowDown');
    expect(document.activeElement).toBe(second);
    const code = element('.source-snapshot .file-viewer-code');
    expect(code.textContent).toContain('preview src/app.tsx');
    await resize(1359);
    expect(element('#dock-files-tree').hidden).toBe(true);
    expect(document.activeElement).toBe(tabButton('files'));
    click(second.querySelector('[data-files-preview]')!);
    click(first);
    press(second, 'Enter');
    click(element('#dock-files-tree [aria-label="Refresh files"]'));
    await resize(1360);
    expect(element('#dock-files-tree').hidden).toBe(false);
    expect(second.tabIndex).toBe(0);
    expect(element('.source-snapshot .file-viewer-code')).toBe(code);
    await activate('[aria-label="Show file tree"]');
    expect(element('[data-tree-path="src/main.ts"]')).toBe(second);
    expect(second.tabIndex).toBe(0);
    expect(document.activeElement).toBe(tabButton('files'));
    expect(reads).toEqual(['src/app.tsx']);
    expect(listWorkspaceTree).toHaveBeenCalledTimes(1);
  });

  it('keeps the single preview layout below the wide boundary, even after growing', async () => {
    const { first, resize, reads } = await previewTree(MIN_TREE_PREVIEW_WIDTH - 1);
    expect(first.isConnected).toBe(false);
    press(separator(), 'End');
    await resize(1690);
    expect(element('[data-files-tree]')).toBeNull();
    expect(panel('files').textContent).toContain('preview src/app.tsx');
    expect(listWorkspaceTree).toHaveBeenCalledTimes(1);
    expect(reads).toEqual(['src/app.tsx']);
  });

  it('hides the companion tree for an Inspector split without discarding its row or source', async () => {
    const { first, reads, resize } = await previewTree();
    const source = element('[data-source-snapshot]');
    Object.defineProperty(element('.workspace-dock-body'), 'clientHeight', { configurable: true, value: 700 });
    await resize(1440);
    await activate('.dock-split-toggle');
    await act(async () => { await vi.dynamicImportSettled(); });
    expect(element('#dock-files-tree').hidden).toBe(true);
    expect(panel('inspector').hidden).toBe(false);
    expect(panel('files')).toBe(source);
    await activate('.dock-split-toggle');
    expect(element('#dock-files-tree').hidden).toBe(false);
    expect(element('[data-tree-path="src/app.tsx"]')).toBe(first);
    expect(element('[data-source-snapshot]')).toBe(source);
    expect(reads).toEqual(['src/app.tsx']);
    expect(listWorkspaceTree).toHaveBeenCalledTimes(1);
  });

  it.each(['another row', 'different chat', 'close preview'])(
    'drops a delayed tree preview after %s without extra reads', async reason => {
      const { first, second, reads, resolve } = await previewTree(MIN_TREE_PREVIEW_WIDTH, true);
      expect(first.isConnected).toBe(true);
      expect(element('.dock-read-panel')).not.toBeNull();
      if (reason === 'different chat') {
        await choose(SESSION_ID_2);
        click(first);
        press(second, 'Enter');
      } else if (reason === 'close preview') await activate('.dock-file-close');
      else await activate('[data-tree-path="src/main.ts"] [data-files-preview]');
      await resolve();
      await act(async () => { await vi.dynamicImportSettled(); });
      expect(container.textContent).not.toContain('preview src/app.tsx');
      if (reason === 'another row') {
        expect(second.getAttribute('aria-selected')).toBe('true');
        expect(panel('files').textContent).toContain('preview src/main.ts');
      } else {
        expect(element('[data-source-snapshot]')).toBeNull();
        expect(element('#dock-files-tree')).toBeNull();
        if (reason === 'close preview') expect(first.isConnected).toBe(true);
      }
      expect(reads).toEqual(reason === 'another row' ? ['src/app.tsx', 'src/main.ts'] : ['src/app.tsx']);
      expect(listWorkspaceTree).toHaveBeenCalledTimes(1);
      expect(native.invoke.mock.calls.some(([name]) => ['send_prompt', 'reply_permission'].includes(name))).toBe(false);
    });

  async function splitFiles(recall = false) {
    const resize = responsiveDock();
    await mount(recall);
    await activate('.dock-trigger[aria-label="Open Files tab"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    const body = element('.workspace-dock-body');
    const measure = (width: number, height = 700) => {
      Object.defineProperty(body, 'clientHeight', { configurable: true, value: height });
      return resize(width);
    };
    await measure(1440);
    await activate('.dock-split-toggle');
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    return measure;
  }

  it.each(['tree', 'different chat', 'resize', 'Escape'])(
    'keeps source in sight with Inspector until %s and never resurrects it on return', async reason => {
      const measure = await splitFiles();
      const normal = native.invoke.getMockImplementation()!;
      const content = '# A local note\nReview me\n';
      native.invoke.mockImplementation(async (name, args) => {
        if (name === 'read_workspace_file') return {
          path: 'README.md', name: 'README.md', dir: '', content, size: content.length, binary: false,
          truncated: false, mtime_ms: 1, extension: 'md', language: 'Markdown',
          copy_ticket: '88888888-1111-4111-8111-111111111111',
        };
        if (name === 'workspace_file_stat') return { size: content.length, mtime_ms: 1 };
        return normal(name, args);
      });
      await activate('[data-tree-path="README.md"]');
      await act(async () => { await vi.dynamicImportSettled(); });
      expect(element('.file-keep-source')).toBeNull();
      await activate('[data-file-view-mode="source"]');
      await activate('.file-keep-source');
      await flushTimer();
      const source = element('[data-source-snapshot]');
      expect(source.textContent).toContain('Review me');
      expect(panel('inspector').hidden).toBe(false);
      expect(document.activeElement).toBe(source.querySelector('.file-viewer-code'));
      const field = element('.composer-input') as HTMLTextAreaElement;
      await typeDraft(field, 'Keep only my draft');
      expect(source.isConnected).toBe(true);
      expect(field.value).toBe('Keep only my draft');
      expect(element('.composer-quote')).toBeNull();
      const old = element('[aria-label="Open current file"]');
      if (reason === 'tree') {
        await activate('[aria-label="Show file tree"]');
        expect(document.activeElement).toBe(tabButton('files'));
        expect(panel('inspector').hidden).toBe(false);
        expect(element('[data-tree-path="README.md"]')).not.toBeNull();
      } else if (reason === 'different chat') {
        await choose(SESSION_ID_2);
        expect(source.isConnected).toBe(false);
        await choose(SESSION_ID);
      } else if (reason === 'Escape') {
        const code = element('.source-snapshot .file-viewer-code');
        code.focus();
        press(code, 'Escape');
      } else {
        await measure(980);
        await measure(1440);
      }
      await flushTimer();
      expect(source.isConnected).toBe(false);
      expect(element('[data-source-snapshot]')).toBeNull();
      click(old);
      expect(state()[0]).toBe(reason === 'tree' ? 'open' : 'closed');
      expect(listWorkspaceTree).toHaveBeenCalledTimes(reason === 'tree' ? 2 : 1);
      expect(native.invoke.mock.calls.filter(([name]) => name === 'read_workspace_file')).toHaveLength(1);
      expect(native.invoke.mock.calls.some(([name]) => name === 'send_prompt')).toBe(false);
      expect(JSON.stringify(localStorage)).not.toContain('Review me');
    });

  it('routes the working plan and panel close shortcuts to the lower Inspector without rereading Files', async () => {
    await splitFiles();
    const toggle = element('.dock-split-toggle');
    expect(toggle.getAttribute('aria-pressed')).toBe('true');
    expect(document.activeElement).toBe(element('.dock-split-grip'));
    expect(visiblePanels()).toEqual([panel('files')]);
    expect(panel('inspector').getAttribute('role')).toBe('region');
    expect(panel('inspector').hidden).toBe(false);
    expect(tabButton('inspector').getAttribute('aria-selected')).toBe('false');
    const field = element('.composer-input') as HTMLTextAreaElement;
    await typeDraft(field, '/todos');
    press(field, 'Enter');
    await flushTimer();
    expect(document.activeElement).toBe(element('.inspector-plan'));
    expect(state()).toEqual(['open', 'files', 'false']);
    press(element('.inspector-plan'), 'Escape');
    await flushTimer();
    expect(state()).toEqual(['open', 'files', 'false']);
    expect(document.activeElement).toBe(toggle);
    expect(panel('inspector').hidden).toBe(true);
    expect(toggle.getAttribute('aria-pressed')).toBe('false');
    await activate('.dock-split-toggle');
    press(element('.dock-split-grip'), 'w', { code: 'KeyW', ctrlKey: true });
    await flushTimer();
    expect(document.activeElement).toBe(toggle);
    expect(panel('inspector').hidden).toBe(true);
    expect(state()).toEqual(['open', 'files', 'false']);
    expect(listWorkspaceTree).toHaveBeenCalledTimes(1);
    expect(reviewChanges).not.toHaveBeenCalled();
    expect(native.invoke.mock.calls.some(([name]) => name === 'send_prompt')).toBe(false);
  });

  async function sourceFromReview(options: { editing?: boolean; recall?: boolean } = {}) {
    const resize = responsiveDock();
    await mount(!!options.recall);
    const original = native.invoke.getMockImplementation()!;
    const content = 'export const dock = "new";\nexport const panel = true;\nexport default dock;\n';
    native.invoke.mockImplementation(async (name, args) => {
      if (name === 'read_workspace_file') return {
        path: 'src/first.ts', dir: 'src', name: 'first.ts', content, size: content.length,
        binary: false, truncated: false, mtime_ms: 20, extension: 'ts', language: 'TypeScript',
        copy_ticket: '88888888-1111-4111-8111-111111111111',
      };
      if (name === 'workspace_file_stat') return { size: content.length, mtime_ms: 20 };
      return original(name, args);
    });
    await activate('.dock-trigger[aria-label="Open Review tab"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    const body = element('.workspace-dock-body');
    const measure = (width: number, height = 700) => {
      Object.defineProperty(body, 'clientHeight', { configurable: true, value: height });
      return resize(width);
    };
    await measure(1440);
    const review = panel('review');
    const action = element('.review-open-file');
    expect(action.dataset.reviewSourcePath).toBe('src/first.ts');
    if (options.editing) {
      await activate('[data-review-comment-button]');
      await typeDraft(element('[data-review-comment-input]') as HTMLTextAreaElement, 'Still drafting');
    }
    await activate('.review-open-file');
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    expect(element('.file-keep-source')).not.toBeNull();
    return { review, action, measure };
  }

  function noExtraReads() {
    expect(listWorkspaceTree).not.toHaveBeenCalled();
    expect(reviewChanges).toHaveBeenCalledTimes(1);
    expect(native.invoke.mock.calls.filter(([cmd]) => cmd === 'read_workspace_file')).toHaveLength(1);
    expect(native.invoke.mock.calls.filter(([cmd]) => ['send_prompt', 'reply_permission', 'save_chat_image',
      'load_session', 'open_session_anywhere', 'read_workspace_media'].includes(cmd))).toEqual([]);
  }

  it('opens a visible source search below Review at its matching column without disturbing the diff', async () => {
    const { review, action } = await sourceFromReview();
    await activate('.file-keep-review');
    await flushTimer();
    const source = element('[data-source-snapshot]');
    const frame = element('.source-snapshot .file-viewer-code-wrap');
    frame.getBoundingClientRect = () => new DOMRect(0, 0, 430, 110);
    const original = Object.getOwnPropertyDescriptor(Range.prototype, 'getBoundingClientRect');
    Object.defineProperty(Range.prototype, 'getBoundingClientRect', {
      configurable: true, value: () => new DOMRect(126, 30, 10, 16),
    });
    try {
      await activate('.source-snapshot .file-find-toggle');
      const query = element('.source-snapshot .file-find-bar input') as HTMLInputElement;
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(query, 'panel');
        query.dispatchEvent(new Event('input', { bubbles: true }));
      });
      noExtraReads();
      await activate('.source-snapshot [aria-label="Open current file"]');
      await flushTimer();
      expect(source.isConnected).toBe(false);
      expect(panel('review')).toBe(review);
      expect(element('.review-open-file')).toBe(action);
      expect(element('.file-viewer-code').getAttribute('aria-description')).toBe('Line 2, column 14 highlighted');
      expect(element('.file-viewer-line[data-selected], .review-find-bar, .composer-quote')).toBeNull();
      expect(reviewChanges).toHaveBeenCalledOnce();
      expect(native.invoke.mock.calls.filter(([cmd]) => cmd === 'read_workspace_file')).toHaveLength(2);
    } finally {
      if (original) Object.defineProperty(Range.prototype, 'getBoundingClientRect', original);
      else Reflect.deleteProperty(Range.prototype, 'getBoundingClientRect');
    }
  });

  it.each(['same', 'repeat', 'hidden', 'disabled', 'refreshed', 'late', 'moved'])(
    'returns to the original Review control or its visible tab after a lower source round trip (%s)', async reason => {
      const { review, action } = await sourceFromReview();
      const rounds = reason === 'repeat' ? 2 : 1;
      const exact = !['hidden', 'disabled', 'refreshed'].includes(reason);
      for (let step = 0; step < rounds; step++) {
        await activate('.file-keep-review');
        await flushTimer();
        const source = element('[data-source-snapshot]');
        expect(source).not.toBeNull();
        if (reason === 'hidden') action.hidden = true;
        if (reason === 'disabled') action.setAttribute('disabled', '');
        if (reason === 'refreshed') {
          await activate('[aria-label="Refresh changes"]');
          await flushTimer();
          expect(action.isConnected).toBe(false);
          expect(element('.review-open-file').dataset.reviewSourcePath).toBe('src/first.ts');
        }
        await activate('.source-snapshot [aria-label="Open current file"]');
        await flushTimer();
        expect(source.isConnected).toBe(false);
        expect(panel('review')).toBe(review);
        expect(element('.file-keep-source')).toBeTruthy();
        expect(!!element('.file-keep-review')).toBe(exact);
      }
      // Commit dismissal synchronously. An async act can yield to the
      // real restore frame before the simulated retirement or focus move.
      act(() => element('.file-viewer-close').click());
      expect(element('.file-viewer-layer')).toBeNull();
      if (reason === 'late') {
        expect(action.hidden).toBe(false);
        action.hidden = true;
      }
      const composer = element('.composer-input');
      if (reason === 'moved') {
        composer.focus();
        expect(document.activeElement).toBe(composer);
      }
      await act(async () => { await new Promise<void>(resolve => requestAnimationFrame(() => resolve())); });
      expect(document.activeElement === (reason === 'moved' ? composer : exact && reason !== 'late' ? action : tabButton('review'))).toBe(true);
      expect(element('[data-source-snapshot]')).toBeNull();
      expect(element('.file-viewer-layer')).toBeNull();
      expect(native.invoke.mock.calls.filter(([cmd]) => cmd === 'read_workspace_file')).toHaveLength(1 + rounds);
      expect(reviewChanges).toHaveBeenCalledTimes(reason === 'refreshed' ? 2 : 1);
      expect(listWorkspaceTree).not.toHaveBeenCalled();
    });

  it('pairs an already reviewed file with the same patch and keeps Find, notes and dismissal local', async () => {
    const { review, action } = await sourceFromReview();
    await activate('.file-keep-review');
    await flushTimer();
    const source = element('[data-source-snapshot]');
    expect(panel('review')).toBe(review);
    expect(element('.review-open-file')).toBe(action);
    expect(state()).toEqual(['open', 'review', 'false']);
    expect(visiblePanels()).toEqual([review]);
    expect(source.getAttribute('role')).toBe('region');
    expect(source.textContent).toContain('export default dock;');
    expect(element('.dock-split-toggle')).toBeNull();
    expect(element('[aria-label="Show file tree"]')).toBeNull();
    expect(panel('inspector').hidden).toBe(true);
    const grip = element('.dock-split-grip');
    expect(grip.textContent).toContain('Source snapshot');
    grip.focus();
    press(grip, 'End');
    expect(grip.getAttribute('aria-valuetext')).toBe('Review 460 pixels, Source snapshot 210 pixels');
    const code = element('.source-snapshot .file-viewer-code');
    code.focus();
    press(code, 'f', { code: 'KeyF', ctrlKey: true });
    await flushTimer();
    const search = element('.source-snapshot .file-find-bar input');
    expect(document.activeElement).toBe(search);
    expect(element('.review-find-bar')).toBeNull();
    press(search, 'Escape');
    expect(element('.file-find-bar')).toBeNull();
    expect(source.isConnected).toBe(true);
    await activate('[data-review-comment-button]');
    const note = element('[data-review-comment-input]') as HTMLTextAreaElement;
    await typeDraft(note, 'Retain this review note');
    code.focus();
    press(code, 'Escape');
    expect(source.isConnected).toBe(false);
    expect(panel('review')).toBe(review);
    expect(element('.review-open-file')).toBe(action);
    expect(element('[data-review-comment-input]')).toBe(note);
    expect(note.value).toBe('Retain this review note');
    expect(document.activeElement).toBe(tabButton('review'));
    noExtraReads();
  });

  it.each(['resize', 'compact', 'expand', 'close', 'shortcut'])(
    'drops only the secondary source on %s, never restoring it without another read', async (reason) => {
      const { review, measure } = await sourceFromReview();
      await measure(1440, 510);
      expect(element('.file-keep-review')).toBeNull();
      expect(element('.file-keep-source')).not.toBeNull();
      await measure(1440);
      await activate('.file-keep-review');
      const source = element('[data-source-snapshot]');
      expect(source).not.toBeNull();
      if (reason === 'resize') {
        element('.source-snapshot .file-viewer-code').focus();
        await measure(1440, 510);
        expect(document.activeElement).toBe(tabButton('review'));
      }
      else if (reason === 'compact') await measure(1000);
      else if (reason === 'expand') {
        await activate('[data-testid="review-expand-action"]');
        await activate('[data-testid="review-expand-action"]');
      } else if (reason === 'close') await activate('[aria-label="Close lower Source snapshot"]');
      else {
        const grip = element('.dock-split-grip');
        grip.focus();
        press(grip, 'w', { code: 'KeyW', ctrlKey: true });
      }
      await measure(1440);
      await flushTimer();
      expect(source.isConnected).toBe(false);
      expect(element('[data-source-snapshot]')).toBeNull();
      expect(panel('review')).toBe(review);
      expect(state()).toEqual(['open', 'review', 'false']);
      noExtraReads();
    });

  it('retires review source when another chat takes over, including per-chat panel recall', async () => {
    await sourceFromReview({ recall: true });
    await activate('.file-keep-review');
    const source = element('[data-source-snapshot]');
    await choose(SESSION_ID_2);
    expect(source.isConnected).toBe(false);
    await choose(SESSION_ID);
    expect(element('[data-source-snapshot]')).toBeNull();
    expect(native.invoke.mock.calls.filter(([cmd]) => cmd === 'read_workspace_file')).toHaveLength(1);
  });

  it('keeps a note already in progress when placing a previously opened source below it', async () => {
    await sourceFromReview({ editing: true });
    const note = element('[data-review-comment-input]') as HTMLTextAreaElement;
    await activate('.file-keep-review');
    expect(element('[data-source-snapshot]')).not.toBeNull();
    expect(element('[data-review-comment-input]')).toBe(note);
    expect(note.value).toBe('Still drafting');
    noExtraReads();
  });

  it('retires the snapshot without a listing or approval when a question takes priority', async () => {
    const { review } = await sourceFromReview();
    await activate('.file-keep-review');
    const old = element('.source-snapshot [aria-label="Open current file"]');
    await act(async () => native.question!({ payload: {
      id: 'q1', call_id: 'c1', session_id: SESSION_ID, created_at: 3,
      questions: [{ question: 'Continue?', options: [{ label: 'Proceed' }], multiple: false, custom: true }],
    } }));
    expect(old.isConnected).toBe(false);
    click(old);
    await flushTimer();
    expect(element('[data-source-snapshot]')).toBeNull();
    expect(element('[data-question-dock]')).not.toBeNull();
    expect(panel('review')).toBe(review);
    noExtraReads();
  });

  it('retains both panel owners through a Review selection until expanded, without dropping notes', async () => {
    await splitFiles();
    const inspector = panel('inspector');
    click(tabButton('review'));
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    expect(panel('inspector')).toBe(inspector);
    expect(inspector.hidden).toBe(false);
    expect(element('.dock-split-grip').getAttribute('aria-controls')).toBe('dock-panel-review');
    expect(visiblePanels()).toEqual([panel('review')]);
    await activate('[data-review-comment-button]');
    const note = element('[data-review-comment-input]') as HTMLTextAreaElement;
    await typeDraft(note, 'Finish this review');
    await activate('[data-testid="review-expand-action"]');
    expect(state()).toEqual(['open', 'review', 'true']);
    expect(panel('inspector').hidden).toBe(true);
    expect(element('.dock-split-toggle')).toBeNull();
    expect(element('[data-review-comment-input]')).toBe(note);
    expect(note.value).toBe('Finish this review');
    await activate('[data-testid="review-expand-action"]');
    expect(element('.dock-split-toggle').getAttribute('aria-pressed')).toBe('false');
    expect(reviewChanges).toHaveBeenCalledTimes(1);
    expect(listWorkspaceTree).toHaveBeenCalledTimes(1);
  });

  it('keeps the native Browser exclusive and never restores a focusable control in a compact dock', async () => {
    const measure = await splitFiles();
    expect(native.invoke.mock.calls.some(([name]) => name.startsWith('browser_'))).toBe(false);
    click(tabButton('browser'));
    await act(async () => { await vi.dynamicImportSettled(); });
    expect(state()).toEqual(['open', 'browser', 'false']);
    expect(panel('inspector').hidden).toBe(true);
    expect(element('.dock-split-grip')).toBeNull();
    expect(element('.dock-split-toggle')).toBeNull();
    click(tabButton('files'));
    await flushTimer();
    const toggle = element('.dock-split-toggle');
    expect(toggle.getAttribute('aria-pressed')).toBe('false');
    toggle.focus();
    await measure(1440, 350);
    expect(document.activeElement).toBe(tabButton('files'));
    expect(toggle.isConnected).toBe(false);
    expect(element('.dock-split-toggle')).toBeNull();
    await measure(1440);
    expect(document.activeElement).toBe(tabButton('files'));
    expect(panel('inspector').hidden).toBe(true);
  });

  it('discards the secondary view on overlay, compact height or chat transitions, leaving a dialog focused', async () => {
    const measure = await splitFiles(true);
    await measure(1100);
    expect(element('.dock-split-toggle')).toBeNull();
    expect(document.activeElement).toBe(tabButton('files'));
    expect(panel('inspector').hidden).toBe(true);
    await measure(1440);
    expect(element('.dock-split-toggle').getAttribute('aria-pressed')).toBe('false');
    await activate('.dock-split-toggle');
    const modal = document.createElement('button');
    modal.setAttribute('aria-modal', 'true');
    container.append(modal);
    modal.focus();
    await measure(1440, 300);
    expect(panel('inspector').hidden).toBe(true);
    expect(document.activeElement).toBe(modal);
    await measure(1440);
    await activate('.dock-split-toggle');
    expect(panel('inspector').hidden).toBe(true);
    modal.remove();
    await activate('.dock-split-toggle');
    expect(panel('inspector').hidden).toBe(false);
    const previous = element('.dock-split-toggle');
    await choose(SESSION_ID_2);
    expect(state()[0]).toBe('closed');
    await choose(SESSION_ID);
    await flushTimer();
    expect(state()).toEqual(['open', 'files', 'false']);
    expect(element('.dock-split-toggle')).not.toBe(previous);
    click(previous);
    expect(panel('inspector').hidden).toBe(true);
    expect(element('.dock-split-grip')).toBeNull();
    expect(readChatDocks().find(row => row.session === SESSION_ID)).toEqual({
      workspace, session: SESSION_ID, tab: 'files', open: true,
    });
    expect(reviewChanges).not.toHaveBeenCalled();
  });

  it('moves focus out of a covered chat on resize and reveals only the draft requested by Ctrl+L', async () => {
    const resize = responsiveDock();
    await mount(false);
    await activate('.dock-trigger[aria-label="Open Files tab"]');
    await flushTimer();
    const field = element('.composer-input') as HTMLTextAreaElement;
    await typeDraft(field, 'Keep this draft');
    await resize(1100);
    expect(field.closest('[inert]')).toBe(element('.workbench-viewport'));
    expect(document.activeElement).toBe(tabButton('files'));
    await resize(1101);
    expect(document.activeElement).toBe(tabButton('files'));
    expect(field.closest('[inert]')).toBeNull();
    await shortcut('l', 'KeyL');
    expect(document.activeElement).toBe(field);
    expect(state()[0]).toBe('open');
    await resize(940);
    await shortcut('l', 'KeyL');
    expect(state()[0]).toBe('closed');
    expect(document.activeElement).toBe(field);
    expect(field.value).toBe('Keep this draft');
    expect(field.closest('[inert]')).toBeNull();
  });

  async function switchToReview(target: HTMLElement) {
    await act(async () => {
      target.focus();
      target.dispatchEvent(new KeyboardEvent('keydown', {
        key: 'R', code: 'KeyR', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
      }));
    });
    await act(async () => { await vi.dynamicImportSettled(); });
    expect(state()[1]).toBe('review');
  }

  it.each(['tab', 'row'])('moves focus from the old Files %s to the newly selected Review tab', async origin => {
    const resize = responsiveDock();
    if (origin === 'row') await resize(940);
    await mount(false);
    await activate('[aria-label="Open Files tab"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    const target = origin === 'tab' ? tabButton('files') : element('[data-tree-path="README.md"]');
    await switchToReview(target);
    expect(document.activeElement === tabButton('review')).toBe(true);
    expect(document.activeElement?.closest('[inert], [hidden]')).toBeNull();
    press(document.activeElement!, 'ArrowLeft');
    await settle();
    expect(state()[1]).toBe('files');
    expect(document.activeElement).toBe(tabButton('files'));
    press(document.activeElement!, 'ArrowRight');
    await settle();
    expect(state()[1]).toBe('review');
    expect(document.activeElement).toBe(tabButton('review'));
  });

  it('retains focus for a rebound Review function key from the Files filter', async () => {
    await mount(false, SESSION_ID, workspace, { toggleReview: ['F8'] });
    await activate('[aria-label="Open Files tab"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    const filter = element('input[aria-label="Filter workspace files"]');
    filter.focus();
    press(filter, 'F8');
    await settle();
    expect(state()[1]).toBe('review');
    expect(document.activeElement).toBe(tabButton('review'));
  });

  it('keeps focus in the visible editor and lower split across unrelated panel commands', async () => {
    await splitFiles();
    const draft = element('.composer-input') as HTMLTextAreaElement;
    await typeDraft(draft, 'Keep editing');
    await switchToReview(draft);
    expect(document.activeElement).toBe(draft);
    expect(draft.value).toBe('Keep editing');
    await activate('#dock-tab-files');
    const grip = element('.dock-split-grip');
    await switchToReview(grip);
    expect(document.activeElement).toBe(grip);
    expect(panel('inspector').hidden).toBe(false);
  });

  it('keeps the selected tab focused when a Review note prevents a Files switch', async () => {
    await mount(false);
    await activate('[aria-label="Open Review tab"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    await activate('[data-review-comment-button]');
    const note = element('[data-review-comment-input]') as HTMLTextAreaElement;
    await typeDraft(note, 'Leave this open');
    tabButton('review').focus();
    press(tabButton('review'), 'ArrowLeft');
    await settle();
    expect(state()[1]).toBe('review');
    expect(document.activeElement === tabButton('review')).toBe(true);
    expect(note.value).toBe('Leave this open');
    expect(listWorkspaceTree).not.toHaveBeenCalled();
  });

  it.each([
    ['browser', 'Open browser', 'ArrowRight', 'cancel-composer'],
    ['inspector', 'Show inspector', 'End', 'save-comment'],
  ] as const)('keeps a live Review note on %s navigation until the author finishes', async (tab, action, key, finish) => {
    await mount(false);
    await activate('[aria-label="Open Review tab"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    await activate('[data-review-comment-button]');
    const note = element('[data-review-comment-input]') as HTMLTextAreaElement;
    await typeDraft(note, 'Keep editing this review');
    note.setSelectionRange(2, 11, 'backward');
    const retained = () => {
      expect(state().slice(0, 2)).toEqual(['open', 'review']);
      expect(element('[data-review-comment-input]')).toBe(note);
      expect([note.value, note.selectionStart, note.selectionEnd, note.selectionDirection])
        .toEqual(['Keep editing this review', 2, 11, 'backward']);
      expect(element('.review-parked')).toBeNull();
    };
    tabButton('review').focus();
    press(tabButton('review'), key);
    await settle();
    retained();
    expect(document.activeElement).toBe(tabButton('review'));
    expect(container.textContent).toContain('Save or cancel the comment first');
    tabButton('files').focus();
    click(tabButton('files'));
    await settle();
    retained();
    expect(document.activeElement).toBe(tabButton('review'));
    await activate('[data-dock-trigger="' + tab + '"]');
    retained();
    note.focus();
    if (tab === 'browser') {
      press(note, 'b', { ctrlKey: true, altKey: true, code: 'KeyB' });
      await settle();
      retained();
    }
    if (tab === 'inspector') {
      await promptCommand('Show working plan');
      await widthFrame();
      retained();
      expect(document.activeElement).toBe(note);
    }
    await promptCommand(action);
    await widthFrame();
    retained();
    expect(document.activeElement).toBe(note);
    expect(reviewChanges).toHaveBeenCalledTimes(1);
    await activate('[data-review-comment-action="' + finish + '"]');
    await settle();
    expect(element('[data-review-comment-input]')).toBeNull();
    if (finish === 'save-comment') {
      await activate('[data-review-comment-action="delete"]');
      const confirmation = element('[data-review-comment-confirm]');
      expect(confirmation).not.toBeNull();
      await activate('[data-dock-close]');
      click(tabButton(tab));
      await settle();
      expect(element('[data-review-comment-confirm]')).toBe(confirmation);
      expect(container.textContent).toContain('Confirm or cancel the deletion first');
      await activate('[data-review-comment-action="cancel-delete"]');
    }
    click(tabButton(tab));
    await settle();
    expect(state().slice(0, 2)).toEqual(['open', tab]);
    expect(native.invoke.mock.calls.some(([name]) => name === 'send_prompt')).toBe(false);
  });

  it.each(['inspector', 'browser'] as const)('parks a note only on deliberate %s activation and resumes in its own chat', async tab => {
    await mount(false);
    const digest = vi.spyOn(crypto.subtle, 'digest');
    try {
      const review = async () => {
        if (state()[0] !== 'open') await activate('[aria-label="Open Review tab"]');
        else if (state()[1] !== 'review') await activate('#dock-tab-review');
        await act(async () => { await vi.dynamicImportSettled(); });
        await flushTimer();
        await act(async () => { await Promise.all(digest.mock.results.map(result => result.value)); });
      };
      await review();
      await activate('[data-review-comment-button]');
      const note = element('[data-review-comment-input]') as HTMLTextAreaElement;
      const body = '  Keep editing this review\nwith context  ';
      await typeDraft(note, body);
      note.setSelectionRange(2, 11, 'backward');
      tabButton(tab).focus();
      click(tabButton(tab));
      await settle();
      expect(state().slice(0, 2)).toEqual(['open', tab]);
      expect(element('[data-review-comment-input]')).toBeNull();
      expect(element('.review-parked')).toBeNull();
      expect(container.textContent).toContain('Draft kept in Review');
      expect(container.textContent).not.toContain(body);
      expect(JSON.stringify(localStorage)).not.toContain('Keep editing this review');
      await choose(SESSION_ID_2);
      expect(activeChat()).toBe(SESSION_ID_2);
      await review();
      expect(element('.review-parked')).toBeNull();
      expect(element('[aria-label="Resume unfinished comment"]')).toBeNull();
      expect(element('[data-review-comment-input]')).toBeNull();
      await choose(SESSION_ID);
      expect(activeChat()).toBe(SESSION_ID);
      await review();
      expect(element('[data-review-comment-input]')).toBeNull();
      await activate('[aria-label="Resume unfinished comment"]');
      await flushTimer();
      const resumed = element('[data-review-comment-input]') as HTMLTextAreaElement;
      expect([resumed.value, resumed.selectionStart, resumed.selectionEnd, resumed.selectionDirection])
        .toEqual([body, 2, 11, 'backward']);
      expect(document.activeElement).toBe(resumed);
      expect(native.invoke.mock.calls.some(([name]) => name === 'send_prompt')).toBe(false);
    } finally {
      digest.mockRestore();
    }
  });

  it('lets the author close the lower Inspector without leaving their Review note', async () => {
    await splitFiles();
    click(tabButton('review'));
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    await activate('[data-review-comment-button]');
    const note = element('[data-review-comment-input]') as HTMLTextAreaElement;
    await typeDraft(note, 'Leave the lower pane');
    expect(panel('inspector').hidden).toBe(false);
    const field = element('.composer-input') as HTMLTextAreaElement;
    await typeDraft(field, '/todos');
    press(field, 'Enter');
    await flushTimer();
    expect(document.activeElement).toBe(element('.inspector-plan'));
    expect(element('[data-review-comment-input]')).toBe(note);
    await activate('[data-dock-trigger="inspector"]');
    expect(panel('inspector').hidden).toBe(true);
    expect(element('[data-review-comment-input]')).toBe(note);
    expect(note.value).toBe('Leave the lower pane');
    expect(container.textContent).not.toContain('Save or cancel the comment first');
  });

  async function promptShortcut(options: KeyboardEventInit = {}) {
    await act(async () => {
      document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', {
        key: 'X', code: 'KeyX', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true, ...options,
      }));
    });
  }

  async function promptCommand(label: string) {
    await shortcut('k', 'KeyK');
    await activate('[role="option"][aria-label="' + label + '"]');
  }

  const output = terminalQuoteDraft('Build finished')!;
  const captureTerminal = async (quote = native.terminalQuote!) => {
    let result: unknown;
    await act(async () => { result = quote(output); });
    return result;
  };

  it('allows terminal quotes only for the current normal composer, including live shell and private modes', async () => {
    await mount(false);
    await shortcut('j', 'KeyJ');
    const original = native.terminalQuote;
    expect(original).toBeDefined();
    const draft = element('.composer-input') as HTMLTextAreaElement;
    await typeDraft(draft, 'Normal draft');
    await promptShortcut();
    const shell = element('[aria-label="Local shell command"]') as HTMLTextAreaElement;
    await typeDraft(shell, 'Unsent shell');
    expect(native.terminalQuote).toBeUndefined();
    expect(await captureTerminal(original)).toBe(false);
    expect(shell.value).toBe('Unsent shell');
    expect(document.activeElement).toBe(shell);
    await promptShortcut();
    const field = element('.composer-input') as HTMLTextAreaElement;
    expect(field.value).toBe('Normal draft');
    expect(element('.composer-quotes')).toBeNull();
    await typeDraft(field, '/goal private draft');
    expect(native.terminalQuote).toBeUndefined();
    expect(await captureTerminal(original)).toBe(false);
    expect(element('.composer-quotes')).toBeNull();
    expect(field.value).toBe('/goal private draft');
    await typeDraft(field, 'Normal draft');
    await choose(SESSION_ID_2);
    expect(activeChat()).toBe(SESSION_ID_2);
    expect(native.terminalQuote).not.toBe(original);
    expect(await captureTerminal(original)).toBe(false);
    expect(element('.composer-quotes')).toBeNull();
    expect(native.terminalQuote).toBeDefined();
    expect(await captureTerminal()).toBe(true);
    expect(element('[data-testid="composer-quotes-count"]').textContent).toBe('1/3');
    expect(native.invoke.mock.calls.some(([name]) =>
      ['terminal_write', 'send_prompt', 'run_session_shell'].includes(name))).toBe(false);
  });

  it('blocks terminal quotes in a worker chat', async () => {
    await mount(false, CHILD_SESSION_ID);
    await shortcut('j', 'KeyJ');
    expect(element('[data-terminal-toggle]').getAttribute('aria-pressed')).toBe('true');
    expect(native.terminalQuote).toBeUndefined();
    expect(element('.composer-quotes')).toBeNull();
  });

  it('keeps a blocked terminal quote retryable and avoids refocusing chat after a duplicate', async () => {
    await mount(false);
    await shortcut('j', 'KeyJ');
    await activate('[aria-label="Open Review tab"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    await activate('[data-testid="review-expand-action"]');
    await activate('[data-review-comment-button]');
    const note = element('[data-review-comment-input]') as HTMLTextAreaElement;
    await typeDraft(note, 'Save before leaving');
    expect(await captureTerminal()).toBe(false);
    expect(note.value).toBe('Save before leaving');
    expect(state()).toEqual(['open', 'review', 'true']);
    expect(element('.composer-quotes')).toBeNull();
    press(note, 'Escape');
    expect(await captureTerminal()).toBe(true);
    expect(state()[0]).toBe('closed');
    expect(element('[data-testid="composer-quotes-count"]').textContent).toBe('1/3');
    const trigger = element('[aria-label="Open Review tab"]');
    trigger.focus();
    expect(await captureTerminal()).toBe(false);
    await flushTimer();
    expect(document.activeElement === trigger).toBe(true);
    expect(element('[data-testid="composer-quotes-count"]').textContent).toBe('1/3');
  });

  it.each(['narrow', 'expanded'])('reveals each requested prompt mode behind the %s dock', async mode => {
    const resize = responsiveDock();
    if (mode === 'narrow') await resize(940);
    await mount(false);
    await typeDraft(element('.composer-input') as HTMLTextAreaElement, 'Chat draft');
    const cover = async () => {
      await activate(mode === 'narrow' ? '[aria-label="Open Files tab"]' : '[aria-label="Open Review tab"]');
      await act(async () => { await vi.dynamicImportSettled(); });
      await flushTimer();
      if (mode === 'expanded') await activate('[data-testid="review-expand-action"]');
      expect(element('.composer-input').closest('[inert]')).toBeTruthy();
    };
    await cover();
    await promptShortcut({ repeat: true });
    await promptShortcut({ isComposing: true });
    expect(element('.shell-composer')).toBeNull();
    expect(state()[0]).toBe('open');
    if (mode === 'narrow') await promptShortcut();
    else await promptCommand('Enter shell mode');
    const shell = element('[aria-label="Local shell command"]') as HTMLTextAreaElement;
    expect(state()[0]).toBe('closed');
    expect(document.activeElement).toBe(shell);
    expect(shell.closest('[inert]')).toBeNull();
    await typeDraft(shell, 'unfinished local command');
    await cover();
    if (mode === 'narrow') await promptCommand('Return to chat');
    else await promptShortcut();
    const draft = element('.composer-input') as HTMLTextAreaElement;
    expect(state()[0]).toBe('closed');
    expect(document.activeElement).toBe(draft);
    expect(draft.value).toBe('Chat draft');
    expect(draft.closest('[inert]')).toBeNull();
    expect(JSON.stringify(localStorage)).not.toContain('unfinished local command');
    expect(native.invoke.mock.calls.some(([name]) => ['send_prompt', 'run_session_shell'].includes(name))).toBe(false);
  });

  it('protects the pending Review comment and the covered draft from prompt mode changes', async () => {
    const resize = responsiveDock();
    await resize(940);
    await mount(false);
    const draft = element('.composer-input') as HTMLTextAreaElement;
    await typeDraft(draft, 'My draft');
    await activate('.dock-trigger[aria-label="Open Review tab"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    await activate('[data-review-comment-button]');
    const note = element('[data-review-comment-input]') as HTMLTextAreaElement;
    await typeDraft(note, 'Keep this note');
    await promptShortcut();
    expect(element('.composer-input')).toBe(draft);
    await promptCommand('Toggle prompt mode');
    await act(async () => { await new Promise<void>(done => requestAnimationFrame(() => done())); });
    expect(document.activeElement).toBe(note);
    expect(note.value).toBe('Keep this note');
    expect(draft.value).toBe('My draft');
    expect(element('.composer-input')).toBe(draft);
    expect(element('.shell-composer')).toBeNull();
    expect(state()[0]).toBe('open');
    expect(native.invoke.mock.calls.some(([name]) => ['send_prompt', 'run_session_shell'].includes(name))).toBe(false);
  });

  async function coveredPicker(expanded = false, edit = false) {
    const resize = responsiveDock();
    if (!expanded) await resize(940);
    await mount(false);
    vi.stubGlobal('__TAURI_INTERNALS__', {});
    const field = element('.composer-input') as HTMLTextAreaElement;
    await typeDraft(field, 'Keep this draft');
    field.setSelectionRange(5, 9, expanded ? 'forward' : 'backward');
    await activate(expanded ? '[aria-label="Open Review tab"]' : '[aria-label="Open Files tab"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    if (expanded) await activate('[data-testid="review-expand-action"]');
    expect(field.closest('[inert]')).toBeTruthy();
    if (edit) {
      await activate('[data-review-comment-button]');
      await typeDraft(element('[data-review-comment-input]') as HTMLTextAreaElement, 'Pending');
    }
    vi.mocked(pickWorkspaceFile).mockReset().mockResolvedValue('/work/demo/src/main.ts');
    vi.mocked(workspaceRelativePath).mockReset().mockResolvedValue('src/main.ts');
    return field;
  }

  it.each(['narrow', 'expanded'])('inserts a picked path visibly beside the %s selection in one undo', async mode => {
    const expanded = mode === 'expanded';
    const field = await coveredPicker(expanded);
    if (expanded) await promptCommand('Attach file…');
    else await shortcut('u', 'KeyU');
    expect(pickWorkspaceFile).toHaveBeenCalledOnce();
    expect(workspaceRelativePath).toHaveBeenCalledWith('/work/demo/src/main.ts');
    expect(state()[0]).toBe('closed');
    expect(field.closest('[inert]')).toBeNull();
    expect(document.activeElement).toBe(field);
    expect(field.value).toBe(expanded ? 'Keep this @src/main.ts  draft' : 'Keep @src/main.ts this draft');
    // jsdom has no native edit history. Supply the WebView's undo events
    // and verify that the original selection is recovered by the editor.
    const previous = Object.getOwnPropertyDescriptor(document, 'execCommand');
    const undo = vi.fn(() => {
      const event = { inputType: 'historyUndo', bubbles: true, cancelable: true };
      field.dispatchEvent(new InputEvent('beforeinput', event));
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, 'Keep this draft');
      field.dispatchEvent(new InputEvent('input', event));
      return true;
    });
    Object.defineProperty(document, 'execCommand', { configurable: true, value: undo });
    try {
      press(field, 'z', { code: 'KeyZ', ctrlKey: true });
      expect(undo).toHaveBeenCalledExactlyOnceWith('undo');
    } finally {
      if (previous) Object.defineProperty(document, 'execCommand', previous);
      else Reflect.deleteProperty(document, 'execCommand');
    }
    expect(field.value).toBe('Keep this draft');
    expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([5, 9, expanded ? 'forward' : 'backward']);
    expect(native.invoke.mock.calls.some(([name]) => ['send_prompt', 'read_workspace_file'].includes(name))).toBe(false);
  });

  it('keeps picker undo local after searching the palette', async () => {
    const field = await coveredPicker();
    const previous = Object.getOwnPropertyDescriptor(document, 'queryCommandEnabled');
    const mixed = vi.fn(() => true);
    Object.defineProperty(document, 'queryCommandEnabled', { configurable: true, value: mixed });
    try {
      await promptCommand('Attach file…');
      expect(mixed).toHaveBeenCalledWith('undo');
      expect(field.value).toBe('Keep @src/main.ts this draft');
      press(field, 'z', { code: 'KeyZ', ctrlKey: true });
      expect(field.value).toBe('Keep this draft');
      expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([5, 9, 'backward']);
      press(field, 'y', { code: 'KeyY', ctrlKey: true });
      expect(field.value).toBe('Keep @src/main.ts this draft');
    } finally {
      if (previous) Object.defineProperty(document, 'queryCommandEnabled', previous);
      else Reflect.deleteProperty(document, 'queryCommandEnabled');
    }
  });

  it('retires an open picker before resolving a path for another chat', async () => {
    const field = await coveredPicker();
    let finish!: (path: string) => void;
    vi.mocked(pickWorkspaceFile).mockReturnValueOnce(new Promise<string>(done => { finish = done; }));
    await shortcut('u', 'KeyU');
    expect(pickWorkspaceFile).toHaveBeenCalledOnce();
    await choose(SESSION_ID_2);
    expect(activeChat()).toBe(SESSION_ID_2);
    const next = element('.composer-input') as HTMLTextAreaElement;
    await typeDraft(next, 'New chat');
    await act(async () => finish('/work/demo/old.ts'));
    expect(workspaceRelativePath).not.toHaveBeenCalled();
    expect(field.value).toBe('Keep this draft');
    expect(next.value).toBe('New chat');
    expect(document.activeElement).toBe(next);
  });

  it('does not turn a private prompt into a file mention', async () => {
    await mount(false);
    vi.stubGlobal('__TAURI_INTERNALS__', {});
    const field = element('.composer-input') as HTMLTextAreaElement;
    await typeDraft(field, '/goal stay private');
    await shortcut('u', 'KeyU');
    expect(pickWorkspaceFile).not.toHaveBeenCalled();
    expect(field.value).toBe('/goal stay private');
    expect(JSON.stringify(localStorage)).not.toContain('stay private');
  });

  it('leaves the covering Files tab and selection intact on picker cancellation and rejection', async () => {
    const field = await coveredPicker();
    vi.mocked(pickWorkspaceFile).mockResolvedValueOnce(null);
    await shortcut('u', 'KeyU');
    expect(workspaceRelativePath).not.toHaveBeenCalled();
    vi.mocked(workspaceRelativePath).mockRejectedValueOnce(new Error('local reason'));
    await shortcut('u', 'KeyU');
    expect(workspaceRelativePath).toHaveBeenCalledOnce();
    expect(state()[0]).toBe('open');
    expect(document.activeElement).toBe(tabButton('files'));
    expect(field.value).toBe('Keep this draft');
    expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([5, 9, 'backward']);
  });

  it.each(['selection', 'draft', 'palette', 'dock'])('discards the picker result after a %s change', async change => {
    const field = await coveredPicker();
    let resolve!: (path: string) => void;
    vi.mocked(workspaceRelativePath).mockReturnValueOnce(new Promise<string>(done => { resolve = done; }));
    await shortcut('u', 'KeyU');
    expect(workspaceRelativePath).toHaveBeenCalledOnce();
    if (change === 'selection') field.setSelectionRange(0, 1);
    if (change === 'draft') {
      await typeDraft(field, 'another draft');
      await typeDraft(field, 'Keep this draft');
      field.setSelectionRange(5, 9, 'backward');
      tabButton('files').focus();
    }
    if (change === 'palette') {
      await shortcut('k', 'KeyK');
      press(element('.palette-search-input'), 'Escape');
      await flushTimer();
      expect(element('.palette-panel')).toBeNull();
    }
    if (change === 'dock') {
      click(tabButton('review'));
      click(tabButton('files'));
    }
    await act(async () => resolve('stale.ts'));
    expect(field.value).toBe('Keep this draft');
    expect(state()[0]).toBe('open');
    expect(field.closest('[inert]')).toBeTruthy();
    expect(document.activeElement).not.toBe(field);
  });

  it('leaves a pending Review note in charge without opening the native picker', async () => {
    const field = await coveredPicker(true, true);
    const note = element('[data-review-comment-input]') as HTMLTextAreaElement;
    await shortcut('u', 'KeyU');
    expect(pickWorkspaceFile).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(note);
    expect(note.value).toBe('Pending');
    expect(field.value).toBe('Keep this draft');
  });

  it('reveals the exact path insertion without editing a covered field or replacing selected text', async () => {
    const resize = responsiveDock();
    await resize(940);
    await mount(false);
    const field = element('.composer-input') as HTMLTextAreaElement;
    await typeDraft(field, 'One two');
    field.setSelectionRange(0, 3, 'forward');
    await activate('.dock-trigger[aria-label="Open Files tab"]');
    await flushTimer();
    const row = element('[data-tree-path="README.md"]');
    act(() => row.focus());
    expect(field.closest('[inert]')).toBeTruthy();
    press(row, 'Enter', { shiftKey: true });
    await settle();
    expect(state()[0]).toBe('closed');
    expect(field.closest('[inert]')).toBeNull();
    expect(document.activeElement).toBe(field);
    expect(field.value).toBe('One @README.md  two');
    expect(field.selectionStart).toBe('One @README.md '.length);
    expect(native.invoke.mock.calls.some(([name]) => name === 'send_prompt')).toBe(false);
  });

  it.each(['narrow', 'expanded'])('protects an unsaved %s Review comment and reveals the saved quote', async mode => {
    const resize = responsiveDock();
    if (mode === 'narrow') await resize(940);
    await mount(false);
    const field = element('.composer-input') as HTMLTextAreaElement;
    await typeDraft(field, 'My draft');
    await activate('.dock-trigger[aria-label="Open Review tab"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    if (mode === 'expanded') await activate('[data-testid="review-expand-action"]');
    expect(field.closest('[inert]')).toBeTruthy();
    await activate('[data-review-comment-button]');
    const note = element('[data-review-comment-input]') as HTMLTextAreaElement;
    await typeDraft(note, 'Pending note');
    await shortcut('l', 'KeyL');
    expect(state()[0]).toBe('open');
    expect(document.activeElement).toBe(note);
    expect(note.value).toBe('Pending note');
    expect(field.value).toBe('My draft');
    await shortcut('k', 'KeyK');
    await activate('[role="option"][aria-label="Focus composer"]');
    await act(async () => { await new Promise<void>((done) => requestAnimationFrame(() => done())); });
    expect(document.activeElement).toBe(note);
    expect(note.value).toBe('Pending note');
    await activate('[data-review-comment-action="save-comment"]');
    await activate('[data-review-comment-action="quote"]');
    await flushTimer();
    expect(state()[0]).toBe('closed');
    expect(document.activeElement).toBe(field);
    expect(field.closest('[inert]')).toBeNull();
    expect(field.value).toBe('My draft');
    expect(element('.composer-quote').textContent).toContain('Pending note');
    expect(native.invoke.mock.calls.some(([name]) => name === 'send_prompt')).toBe(false);
  });

  it('flags a covered agent question and opens it only after the current comment is safe', async () => {
    const resize = responsiveDock();
    await resize(940);
    await mount(false);
    await activate('.dock-trigger[aria-label="Open Review tab"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await activate('[data-review-comment-button]');
    const note = element('[data-review-comment-input]') as HTMLTextAreaElement;
    await typeDraft(note, 'Do not lose me');
    await act(async () => native.question!({ payload: {
      id: 'q1', call_id: 'c1', session_id: SESSION_ID, created_at: 3,
      questions: [{ question: 'Which project?', options: [{ label: 'Demo' }], multiple: false, custom: true }],
    } }));
    expect(element('[data-question-dock]').closest('[inert]')).toBeTruthy();
    expect(element('[data-question-banner]').closest('[inert]')).toBeNull();
    await activate('.question-banner-answer');
    expect(state()[0]).toBe('open');
    expect(note.value).toBe('Do not lose me');
    await activate('[data-review-comment-action="cancel-composer"]');
    await activate('.question-banner-answer');
    expect(state()[0]).toBe('closed');
    expect(element('[data-question-banner]')).toBeNull();
    expect(element('[data-question-dock]').closest('[inert]')).toBeNull();
    expect(element('[data-question-dock]').contains(document.activeElement)).toBe(true);
  });


  it('jumps to the working plan while ordinary Inspector opens still focus its tab', async () => {
    await mount(false);
    const field = element('.composer-input') as HTMLTextAreaElement;
    await act(async () => {
      field.focus();
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, '/todos');
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
    press(field, 'Enter');
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    const plan = element('.inspector-plan');
    expect(document.activeElement).toBe(plan);
    expect(state().slice(0, 2)).toEqual(['open', 'inspector']);
    press(plan, 'Escape');
    await flushTimer();
    expect(state()[0]).toBe('closed');
    await activate('[data-inspector-toggle]');
    await flushTimer();
    expect(document.activeElement).toBe(tabButton('inspector'));
    expect(container.querySelector('.inspector-plan')).toBeNull();
    expect(native.invoke.mock.calls.some(([name]) => name === 'send_prompt')).toBe(false);
  });

  const headerAction = (id: string) =>
    document.querySelector<HTMLButtonElement>('#workspace-header-menu [data-menu-item="' + id + '"]');

  const reviewWidthChoice = (expanded: boolean) =>
    '[role="option"][aria-label="' + (expanded ? 'Restore' : 'Expand') + ' Review"]';
  const widthFrame = () => act(async () => {
    await new Promise<void>(done => requestAnimationFrame(() => done()));
  });

  it('expands the active Review from commands and restores its child without losing a pending note', async () => {
    await mount(false);
    await activate('[aria-label="Open Review tab"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    const button = element('[data-testid="review-expand-action"]');
    expect(button.getAttribute('aria-keyshortcuts')).toBeNull();
    expect(button.title).toBe('Expand Review to the full workspace width');
    await activate('[data-review-comment-button]');
    const note = element('[data-review-comment-input]') as HTMLTextAreaElement;
    await typeDraft(note, 'Keep this review note');
    note.setSelectionRange(5, 9, 'backward');
    const reads = vi.mocked(reviewChanges).mock.calls.length;
    for (const expanded of [false, true]) {
      await shortcut('k', 'KeyK');
      expect(element(reviewWidthChoice(expanded)).getAttribute('aria-disabled')).not.toBe('true');
      expect(element(reviewWidthChoice(!expanded))).toBeNull();
      await activate(reviewWidthChoice(expanded));
      await widthFrame();
      expect(state()).toEqual(['open', 'review', String(!expanded)]);
      expect(document.activeElement === note).toBe(true);
      expect(note.value).toBe('Keep this review note');
      expect([note.selectionStart, note.selectionEnd, note.selectionDirection]).toEqual([5, 9, 'backward']);
      expect(element('[data-testid="review-expand-action"]')).toBe(button);
    }
    expect(vi.mocked(reviewChanges).mock.calls).toHaveLength(reads);
    expect(native.invoke.mock.calls.some(([name]) => ['load_session', 'send_prompt'].includes(name))).toBe(false);
  });

  it('advertises and runs a rebound Review width key without taking the editor, menu or palette keys', async () => {
    await mount(false, SESSION_ID, workspace, { expandReview: ['F8', 'F9'] });
    const draft = element('.composer-input') as HTMLTextAreaElement;
    await typeDraft(draft, 'Pending chat');
    press(draft, 'F8');
    expect(state()[0]).toBe('closed');
    await activate('[aria-label="Open Files tab"]');
    await flushTimer();
    press(tabButton('files'), 'F8');
    expect(state()).toEqual(['open', 'files', 'false']);
    await shortcut('k', 'KeyK');
    expect(element(reviewWidthChoice(false))).toBeNull();
    press(element('.palette-search-input'), 'Escape');
    await widthFrame();
    await switchToReview(tabButton('files'));
    const button = element('[data-testid="review-expand-action"]');
    expect(button.getAttribute('aria-keyshortcuts')).toBe('F8 F9');
    expect(button.title).toBe('Expand Review to the full workspace width (F8)');
    tabButton('review').focus();
    press(button, 'F8');
    expect(state()[2]).toBe('false');
    button.focus();
    const altGraph = new KeyboardEvent('keydown', { key: 'F8', bubbles: true, cancelable: true });
    vi.spyOn(altGraph, 'getModifierState').mockImplementation(modifier => modifier === 'AltGraph');
    act(() => { button.dispatchEvent(altGraph); });
    const menu = document.createElement('div');
    menu.role = 'menu';
    container.append(menu);
    try {
      press(button, 'F8');
      expect(state()[2]).toBe('false');
    } finally {
      menu.remove();
    }
    for (const init of [{ repeat: true }, { isComposing: true }, { keyCode: 229 }]) press(button, 'F8', init);
    expect(state()[2]).toBe('false');
    await shortcut('k', 'KeyK');
    expect(element(reviewWidthChoice(false)).textContent).toContain('F8');
    press(element('.palette-search-input'), 'F8');
    expect(state()[2]).toBe('false');
    press(element('.palette-search-input'), 'Escape');
    await widthFrame();
    button.focus();
    press(button, 'F8');
    expect(state()).toEqual(['open', 'review', 'true']);
    expect(button.title).toBe('Restore the dock (F8)');
    expect(document.activeElement).toBe(button);
    press(button, 'F9');
    expect(state()).toEqual(['open', 'review', 'false']);
    expect(document.activeElement).toBe(button);
    await typeDraft(draft, 'Pending chat');
    await promptCommand('Expand Review');
    await widthFrame();
    expect(document.activeElement).toBe(tabButton('review'));
    expect(draft.value).toBe('Pending chat');
    press(tabButton('review'), 'Escape');
    expect(state()).toEqual(['open', 'review', 'false']);
  });

  it('keeps Escape local to the palette and comment editor before restoring Review from the tab strip', async () => {
    await mount(false, SESSION_ID, workspace, { expandReview: ['F8'] });
    await activate('[aria-label="Open Review tab"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    await activate('[data-review-comment-button]');
    const note = element('[data-review-comment-input]') as HTMLTextAreaElement;
    await typeDraft(note, 'Editing');
    press(note, 'F8');
    expect(document.activeElement).toBe(note);
    expect(state()[2]).toBe('true');
    await shortcut('k', 'KeyK');
    press(element('.palette-search-input'), 'Escape');
    await widthFrame();
    expect(document.activeElement).toBe(note);
    expect(note.value).toBe('Editing');
    expect(state()[2]).toBe('true');
    press(note, 'Escape');
    expect(element('[data-review-comment-input]')).toBeNull();
    expect(state()).toEqual(['open', 'review', 'true']);
    const tab = tabButton('review');
    tab.focus();
    press(tab, 'Escape', { repeat: true });
    expect(state()[2]).toBe('true');
    press(tab, 'Escape');
    expect(state()).toEqual(['open', 'review', 'false']);
    press(tab, 'Escape');
    expect(state()).toEqual(['closed', 'review', 'false']);
  });

  it('keeps the chosen Last turn file, hunk and marks in the inert Review behind the command palette', async () => {
    vi.stubGlobal('__TAURI_INTERNALS__', {});
    const message_id = 'bbbb0000-1111-4111-8111-111111111111';
    const result_id = 'cccc0000-1111-4111-8111-111111111111';
    const call_id = 'operation';
    const name = 'apply_patch';
    const diff = ['one.txt', 'two.txt'].map(path =>
      '--- a/' + path + '\n+++ b/' + path + '\n@@ -1 +1 @@\n-old\n+new\n@@ -9 +9 @@\n-a\n+b\n').join('');
    await mount(false, SESSION_ID, workspace, undefined, [], [
      userMessage('aaaa0000-1111-4111-8111-111111111111', 'Update', 1, SESSION_ID),
      assistantMessage(message_id, [toolCallPart(call_id, name, {})], 2, SESSION_ID),
      { ...toolMessage(result_id, [toolResultPart(call_id, name, 'Done')], 3, SESSION_ID),
        tool_changes: [{ name, call_id, message_id, result_id, diff }] },
    ]);
    await activate('[aria-label="Open Review tab"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    await activate('[data-review-source="turn"]');
    const select = (label: string) => {
      const choice = element('[aria-label="Last turn ' + label + '"]') as HTMLSelectElement;
      act(() => {
        choice.selectedIndex = 1;
        choice.dispatchEvent(new Event('change', { bubbles: true }));
      });
      return choice;
    };
    const file = select('file');
    const hunk = select('hunk page');
    const mark = element('[aria-label="Mark file reviewed"]') as HTMLInputElement;
    click(mark);
    hunk.focus();
    const reads = vi.mocked(reviewChanges).mock.calls.length;
    for (const expanded of [false, true]) {
      await shortcut('k', 'KeyK');
      expect(hunk.closest('[inert]')).not.toBeNull();
      expect(hunk.isConnected).toBe(true);
      await activate(reviewWidthChoice(expanded));
      await widthFrame();
      expect(state()).toEqual(['open', 'review', String(!expanded)]);
      expect(document.activeElement === hunk).toBe(true);
      expect([file.selectedIndex, hunk.selectedIndex, mark.checked]).toEqual([1, 1, true]);
    }
    expect(vi.mocked(reviewChanges).mock.calls).toHaveLength(reads);
    await choose(SESSION_ID_2);
    expect(hunk.isConnected).toBe(false);
    expect(element('.review-turn-body')).toBeNull();
  });

  it.each(['expand', 'restore', 'resizer', 'palette'])(
    'returns the hidden %s control to the current dock tab on compact resize', async mode => {
      const resize = responsiveDock();
      await resize(1440);
      await mount(false);
      await activate('[aria-label="Open Review tab"]');
      await act(async () => { await vi.dynamicImportSettled(); });
      await flushTimer();
      const control = mode === 'resizer' ? separator() : element('[data-testid="review-expand-action"]');
      if (mode === 'restore' || mode === 'palette') click(control);
      control.focus();
      if (mode === 'palette') {
        await shortcut('k', 'KeyK');
        const search = element('.palette-search-input');
        await resize(940);
        expect(document.activeElement).toBe(search);
        press(search, 'Escape');
        await widthFrame();
      } else {
        // Hiding the control can cause a native blur before the resize event.
        window.innerWidth = 940;
        if (mode !== 'expand') control.blur();
        await resize(940);
      }
      const tab = tabButton('review');
      expect(document.activeElement).toBe(tab);
      press(tab, 'Escape');
      await settle();
      expect(state()[0]).toBe('closed');
    },
  );

  it('leaves a newer focus choice and a live Review comment alone on compact resize', async () => {
    const resize = responsiveDock();
    await resize(1440);
    await mount(false);
    await activate('[aria-label="Open Review tab"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    const control = element('[data-testid="review-expand-action"]');
    control.focus();
    const outside = document.createElement('button');
    document.body.append(outside);
    try {
      outside.focus();
      await resize(940);
      expect(document.activeElement).toBe(outside);
      await resize(1440);
      control.focus();
      outside.focus();
      outside.blur();
      await resize(940);
      expect(document.activeElement).toBe(document.body);
    } finally {
      outside.remove();
    }
    await resize(1440);
    control.focus();
    await activate('[data-review-comment-button]');
    const note = element('[data-review-comment-input]') as HTMLTextAreaElement;
    await typeDraft(note, 'Keep my note');
    note.setSelectionRange(2, 8, 'backward');
    await resize(940);
    expect(document.activeElement).toBe(note);
    expect([note.value, note.selectionStart, note.selectionEnd, note.selectionDirection])
      .toEqual(['Keep my note', 2, 8, 'backward']);
  });

  it('omits Review width actions in compact layouts and rechecks a resize before selection', async () => {
    const resize = responsiveDock();
    await resize(1101);
    await mount(false, SESSION_ID, workspace, { expandReview: ['F8'] });
    await activate('[aria-label="Open Review tab"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    await shortcut('k', 'KeyK');
    const choice = element(reviewWidthChoice(false));
    expect(choice).not.toBeNull();
    window.innerWidth = 1100;
    click(choice);
    expect(state()).toEqual(['open', 'review', 'false']);
    await resize(1100);
    expect(element(reviewWidthChoice(false))).toBeNull();
    press(element('.palette-search-input'), 'Escape');
    await widthFrame();
    const tab = tabButton('review');
    tab.focus();
    press(tab, 'F8');
    expect(state()[2]).toBe('false');
    await resize(1450);
    press(tab, 'F8');
    expect(state()[2]).toBe('true');
    await resize(940);
    press(tab, 'F8');
    expect(state()[2]).toBe('true');
    await shortcut('k', 'KeyK');
    expect(element(reviewWidthChoice(true))).toBeNull();
    press(element('.palette-search-input'), 'Escape');
    await widthFrame();
    await resize(1450);
    await promptCommand('Restore Review');
    expect(state()).toEqual(['open', 'review', 'false']);
  });

  const chatLayout = '[role="option"][aria-label="Chat only"]';
  const splitLayout = '[role="option"][aria-label="Split panel"]';
  const layoutKeys = { panelChatOnly: ['F8'], panelSplit: ['F2'] };

  const fullKeys = { ...layoutKeys, panelFull: ['F3'] };
  const exitFull = '[aria-label="Exit full panel"].dock-exit-full';
  const fullChoice = '[role="option"][aria-label="Full panel"]';

  const overlayKeys = { ...fullKeys, panelOverlay: ['F4'] };
  const chatToggle = '.dock-chat-toggle';
  const showChoice = '[role="option"][aria-label="Show chat"]';

  const layoutButton = '[aria-label="Panel layout"].panel-layout-button';
  const layoutItem = (id: string) =>
    document.querySelector<HTMLButtonElement>('#panel-layout-menu [data-menu-item="panel-' + id + '"]')!;

  it('opens Full panel with Alt-click while ordinary activation keeps the remembered panel and draft', async () => {
    await responsiveDock()(1440);
    await mount(false);
    const button = element('[data-dock-toggle]');
    expect(button.getAttribute('aria-description')).toMatch(/(Alt|Option)-click/);
    const field = element('.composer-input') as HTMLTextAreaElement;
    await typeDraft(field, 'Keep this selected');
    field.setSelectionRange(2, 11, 'backward');
    pointer(button, 'click', { altKey: true });
    await widthFrame();
    expect(state()).toEqual(['open', 'files', 'false']);
    expect(element(exitFull)).not.toBeNull();
    expect(document.activeElement).toBe(tabButton('files'));
    await activate(exitFull);
    await flushTimer();
    expect(state()[0]).toBe('closed');
    expect(document.activeElement).toBe(button);
    await activate('[data-dock-trigger="inspector"]');
    await activate('[data-dock-toggle]');
    expect(state()[0]).toBe('closed');
    await activate('[data-dock-toggle]');
    expect(state().slice(0, 2)).toEqual(['open', 'inspector']);
    expect(element(exitFull)).toBeNull();
    pointer(button, 'click', { altKey: true });
    await widthFrame();
    expect(element(exitFull)).not.toBeNull();
    expect(document.activeElement).toBe(tabButton('inspector'));
    await activate(exitFull);
    await widthFrame();
    expect(state().slice(0, 2)).toEqual(['open', 'inspector']);
    expect(element('.composer-input')).toBe(field);
    expect([field.value, field.selectionStart, field.selectionEnd, field.selectionDirection])
      .toEqual(['Keep this selected', 2, 11, 'backward']);
  });

  it('exposes the panel layout picker by context click, keyboard and a visible menu button', async () => {
    await responsiveDock()(1440);
    await mount(false, SESSION_ID, workspace, fullKeys);
    const button = element('[data-dock-toggle]');
    const picker = element(layoutButton);
    expect(picker.getAttribute('aria-haspopup')).toBe('menu');
    act(() => button.focus());
    for (const init of [{ repeat: true }, { isComposing: true }, { keyCode: 229 },
      { metaKey: true }, { ctrlKey: true }, { shiftKey: true }]) {
      press(button, 'ArrowDown', init);
      expect(getContextMenuRequest()).toBeNull();
    }
    for (const open of [
      () => pointer(button, 'contextmenu', { button: 2 }),
      () => press(button, 'ContextMenu'),
      () => press(button, 'F10', { shiftKey: true }),
      () => press(button, 'ArrowDown'),
    ]) {
      open();
      expect(picker.getAttribute('aria-expanded'), String(open)).toBe('true');
      expect(picker.getAttribute('aria-controls')).toBe('panel-layout-menu');
      expect(document.activeElement).toBe(layoutItem('chat-only'));
      expect(layoutItem('chat-only').textContent).toBe('Chat onlyF8');
      expect(layoutItem('chat-only').title).toBe('Current layout');
      expect(layoutItem('split').textContent).toBe('Split panelF2');
      expect(layoutItem('full').textContent).toBe('Full panelF3');
      press(layoutItem('chat-only'), 'Escape');
      expect(getContextMenuRequest()).toBeNull();
      expect(document.activeElement).toBe(button);
    }
    await activate(layoutButton);
    pointer(picker, 'pointerdown');
    expect(getContextMenuRequest()?.menuId).toBe('panel-layout-menu');
    await activate(layoutButton);
    expect(getContextMenuRequest()).toBeNull();
    expect(document.activeElement).toBe(picker);
    press(picker, 'ArrowDown');
    pointer(element('.composer-input'), 'pointerdown');
    expect(getContextMenuRequest()).toBeNull();
    expect(picker.getAttribute('aria-expanded')).toBe('false');
    expect(picker.hasAttribute('aria-controls')).toBe(false);
    await activate(layoutButton);
    press(layoutItem('chat-only'), 'ArrowDown');
    expect(document.activeElement).toBe(layoutItem('split'));
    await act(async () => layoutItem('split').click());
    await flushTimer();
    expect(state().slice(0, 2)).toEqual(['open', 'files']);
    await activate(layoutButton);
    expect(layoutItem('split').title).toBe('Current layout');
    await act(async () => layoutItem('split').click());
    expect(state().slice(0, 2)).toEqual(['open', 'files']);
    expect(document.activeElement).toBe(picker);
    await activate(layoutButton);
    await act(async () => layoutItem('chat-only').click());
    await flushTimer();
    expect(state()[0]).toBe('closed');
    expect(document.activeElement).toBe(picker);
    expect(native.invoke.mock.calls.some(([name]) => ['send_prompt', 'load_session'].includes(name))).toBe(false);
  });

  it('leaves Alt+Down with session navigation when the panel layout trigger has focus', async () => {
    await responsiveDock()(1440);
    await mount(false);
    const toggle = element('[data-dock-toggle]');
    act(() => toggle.focus());
    press(toggle, 'ArrowDown', { altKey: true, code: 'ArrowDown' });
    await flushTimer();
    expect(getContextMenuRequest()).toBeNull();
    expect(activeChat()).toBe(SESSION_ID_2);
    expect(state()[0]).toBe('closed');
  });

  it('folds panel layout choices into More, retires stale menu items and excludes narrow overlays', async () => {
    const resize = responsiveDock();
    await resize(1440);
    await mount(false);
    const more = element('.header-more');
    vi.spyOn(more, 'getClientRects').mockReturnValue({ length: 1 } as DOMRectList);
    await activate('.header-more');
    const rows = getContextMenuRequest()!.sections.find(section => section.id === 'layouts')!.items;
    expect(rows.map(row => [row.label, row.shortcut])).toEqual([
      ['Chat only', ''], ['Split panel', ''], ['Full panel', ''],
    ]);
    expect(headerAction('panel-full')!.querySelector('.context-menu-shortcut')).toBeNull();
    pointer(more, 'pointerdown');
    expect(getContextMenuRequest()?.menuId).toBe('workspace-header-menu');
    await activate('.header-more');
    expect(getContextMenuRequest()).toBeNull();
    expect(document.activeElement).toBe(more);
    await activate('.header-more');
    await act(async () => headerAction('panel-full')!.click());
    await widthFrame();
    expect(element(exitFull)).not.toBeNull();
    await activate(exitFull);
    await flushTimer();
    expect(document.activeElement).toBe(more);
    await activate(layoutButton);
    const saved = getContextMenuRequest()!.sections[0].items;
    await choose(SESSION_ID_2);
    expect(getContextMenuRequest()).toBeNull();
    await choose(SESSION_ID);
    await act(async () => { await saved[1].onSelect(); await saved[2].onSelect(); });
    expect(state()[0]).toBe('closed');
    await activate(layoutButton);
    const stale = getContextMenuRequest()!.sections[0].items[2];
    await resize(1100);
    expect(getContextMenuRequest()).toBeNull();
    expect(element(layoutButton)).toBeNull();
    await act(async () => { await stale.onSelect(); });
    pointer(element('[data-dock-toggle]'), 'click', { altKey: true });
    expect(state()[0]).toBe('closed');
    await activate('.header-more');
    expect(headerAction('panel-full')).toBeNull();
    expect(headerAction('dock')).not.toBeNull();
    await act(async () => headerAction('dock')!.click());
    expect(state().slice(0, 2)).toEqual(['open', 'files']);
    expect(element(exitFull)).toBeNull();
  });

  it('returns the panel layout menu to the compact trigger unless another owner has taken focus', async () => {
    const resize = responsiveDock();
    await resize(1440);
    await mount(false);
    const toggle = element('[data-dock-toggle]');
    vi.spyOn(toggle, 'getClientRects').mockReturnValue({ length: 1 } as DOMRectList);
    await activate(layoutButton);
    await resize(1100);
    await widthFrame();
    expect(element(layoutButton)).toBeNull();
    expect(getContextMenuRequest()).toBeNull();
    expect(document.activeElement).toBe(toggle);
    await resize(1440);
    await activate(layoutButton);
    const field = element('.composer-input');
    // The menu releases focus during resize, then restores it on the next
    // frame. Exercise a later owner in that same turn, even when awaiting
    // React's act() takes longer than a frame on a busy runner.
    window.addEventListener('resize', () => field.focus(), { once: true });
    await resize(1100);
    await widthFrame();
    expect(document.activeElement).toBe(field);
    await resize(1440);
    await activate(layoutButton);
    window.addEventListener('resize', () => window.dispatchEvent(new Event('blur')), { once: true });
    await resize(1100);
    await widthFrame();
    expect(document.activeElement).not.toBe(toggle);
    expect(getContextMenuRequest()).toBeNull();
    act(() => { window.dispatchEvent(new Event('focus')); });
  });

  it('keeps a Review draft when the panel layout menu moves it into Full panel', async () => {
    await responsiveDock()(1440);
    await mount(false);
    await activate('[data-dock-trigger="review"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    await activate('[data-review-comment-button]');
    const note = element('[data-review-comment-input]') as HTMLTextAreaElement;
    await typeDraft(note, 'Keep this pending note');
    note.setSelectionRange(2, 11, 'backward');
    await activate(layoutButton);
    expect(layoutItem('chat-only').disabled).toBe(true);
    expect(layoutItem('chat-only').title).toBe('Save or cancel the comment first');
    expect(document.activeElement).toBe(layoutItem('split'));
    await act(async () => layoutItem('full').click());
    await widthFrame();
    expect(element(exitFull)).not.toBeNull();
    expect(document.activeElement).toBe(tabButton('review'));
    await activate(exitFull);
    await widthFrame();
    expect(element('[data-review-comment-input]')).toBe(note);
    expect([note.value, note.selectionStart, note.selectionEnd, note.selectionDirection])
      .toEqual(['Keep this pending note', 2, 11, 'backward']);
  });

  it('reveals one live transcript with Show chat and collapses it before leaving Full panel', async () => {
    await responsiveDock()(1440);
    await mount(false, SESSION_ID, workspace, overlayKeys);
    const field = element('.composer-input') as HTMLTextAreaElement;
    const log = element('.workbench-scroll');
    await typeDraft(field, 'Keep this selected');
    field.setSelectionRange(2, 11, 'backward');
    press(field, 'F4');
    expect(element(chatToggle)).toBeNull();
    await shortcut('k', 'KeyK');
    expect(element(showChoice)).toBeNull();
    await activate(fullChoice);
    await flushTimer();
    const control = element(chatToggle);
    expect(control.getAttribute('aria-controls')).toBe(log.id);
    expect(control.getAttribute('aria-label')).toBe('Show chat');
    expect(control.getAttribute('aria-expanded')).toBe('false');
    expect(control.getAttribute('aria-keyshortcuts')).toBe('F4');
    await activate(chatToggle);
    await widthFrame();
    expect(control.getAttribute('aria-label')).toBe('Hide chat');
    expect(control.getAttribute('aria-expanded')).toBe('true');
    expect(document.activeElement).toBe(log);
    expect(container.querySelectorAll('.workbench-scroll')).toHaveLength(1);
    expect(container.querySelectorAll('.composer-input')).toHaveLength(1);
    expect(element('.has-panel-chat .workbench-scroll')).toBe(log);
    const range = document.createRange();
    range.selectNodeContents(log);
    const selection = document.getSelection()!;
    selection.removeAllRanges();
    selection.addRange(range);
    const selected = selection.toString();
    expect(selected).toContain('Inspect this file');
    press(log, 'F4');
    press(log, 'Escape');
    expect(selection.toString()).toBe(selected);
    expect(control.getAttribute('aria-expanded')).toBe('true');
    selection.removeAllRanges();
    press(log, 'Escape');
    await widthFrame();
    expect(control.getAttribute('aria-expanded')).toBe('false');
    expect(document.activeElement).toBe(control);
    expect(state()).toEqual(['open', 'files', 'false']);
    press(control, 'Escape');
    await flushTimer();
    expect(element(exitFull)).toBeNull();
    expect(state()[0]).toBe('closed');
    expect(element('.composer-input')).toBe(field);
    expect([field.value, field.selectionStart, field.selectionEnd, field.selectionDirection])
      .toEqual(['Keep this selected', 2, 11, 'backward']);
    expect(native.invoke.mock.calls.some(([name]) => ['cancel_turn', 'send_prompt'].includes(name))).toBe(false);
  });

  async function sendFromPanel(action = 'Enter') {
    await responsiveDock()(1440);
    await mount(false, SESSION_ID, workspace, { ...overlayKeys, panelFull: [], composerInPlace: ['F3'] });
    await promptCommand('Full panel');
    await flushTimer();
    await activate(chatToggle);
    await widthFrame();
    const field = element('.composer-input') as HTMLTextAreaElement;
    const log = element('.workbench-scroll');
    const shown = () => element(chatToggle).getAttribute('aria-expanded');
    Object.defineProperties(log, { scrollHeight: { value: 940 }, clientHeight: { value: 280 } });
    if (action === 'in place') {
      await act(async () => { log.scrollTop = 125; log.dispatchEvent(new Event('scroll')); });
    }
    await typeDraft(field, 'Check the selected file');
    const normal = native.invoke.getMockImplementation()!;
    let acknowledge!: (value: object) => void;
    let reject!: (error: Error) => void;
    native.invoke.mockImplementation(async (name, args) => name === 'send_prompt'
      ? new Promise((resolve, refuse) => { acknowledge = resolve; reject = refuse; })
      : normal(name, args));
    if (action === 'Send') await activate('.composer-send');
    else await act(async () => press(field, action === 'in place' ? 'F3' : 'Enter'));
    await widthFrame();
    expect(native.invoke.mock.calls.filter(([cmd]) => cmd === 'send_prompt')).toHaveLength(1);
    expect(shown()).toBe('true');
    expect(field.value).toBe('');
    const finish = async (mode?: string) => {
      await act(async () => {
        if (mode === 'reject') reject(new Error('Host declined the request'));
        else acknowledge({
          turn_id: '55667788-1111-4111-8111-111111111111',
          session_id: mode === 'other chat' ? SESSION_ID_2 : SESSION_ID,
          created_workspace: mode === 'other project' ? '/work/elsewhere' : workspace,
        });
      });
      await widthFrame();
    };
    return { field, log, shown, finish };
  }

  it.each(['Enter', 'Send', 'in place'])(
    'returns to Full panel only after a confirmed direct %s and keeps the prompt focused', async action => {
      const { field, log, shown, finish } = await sendFromPanel(action);
      await finish();
      expect(shown()).toBe('false');
      expect(element(exitFull)).not.toBeNull();
      expect(document.activeElement).toBe(field);
      expect(field.value).toBe('');
      press(field, 'F4');
      await widthFrame();
      expect(shown()).toBe('true');
      expect(document.activeElement).toBe(field);
      expect(element('.workbench-scroll')).toBe(log);
      expect(log.textContent).toContain('Check the selected file');
      if (action === 'in place') expect(log.scrollTop).toBe(125);
    },
  );

  it.each(['reject', 'other chat', 'other project', 'new draft', 'reopen', 'selection', 'reader', 'question', 'blur'])(
    'keeps the expanded chat after a pending direct send encounters %s', async mode => {
      const { field, log, shown, finish } = await sendFromPanel();
      if (mode === 'new draft') await typeDraft(field, 'A later draft');
      if (mode === 'reopen') {
        press(field, 'F4');
        await widthFrame();
        expect(shown()).toBe('false');
        press(field, 'F4');
        await widthFrame();
        expect(document.activeElement).toBe(field);
      }
      if (mode === 'selection') {
        const range = document.createRange();
        range.selectNodeContents(log);
        document.getSelection()!.removeAllRanges();
        document.getSelection()!.addRange(range);
      }
      if (mode === 'reader') await act(async () => log.focus());
      if (mode === 'question') await act(async () => native.question!({ payload: {
        id: 'q1', call_id: 'c1', session_id: SESSION_ID, created_at: 3,
        questions: [{ question: 'Continue?', options: [{ label: 'Proceed' }], multiple: false, custom: true }],
      } }));
      if (mode === 'blur') act(() => { window.dispatchEvent(new Event('blur')); });
      await finish(mode);
      expect(shown()).toBe('true');
      if (mode === 'reject') expect(field.value).toBe('Check the selected file');
      if (mode === 'new draft') expect(field.value).toBe('A later draft');
      if (mode === 'reader') expect(document.activeElement).toBe(log);
      if (mode === 'selection') {
        expect(document.getSelection()!.toString()).toContain('Check the selected file');
        document.getSelection()!.removeAllRanges();
      }
      if (mode === 'question') expect(element('[data-question-dock]')).not.toBeNull();
      if (mode === 'blur') act(() => { window.dispatchEvent(new Event('focus')); });
      expect(native.invoke.mock.calls.some(([cmd]) => ['cancel_turn', 'reply_permission'].includes(cmd))).toBe(false);
    },
  );

  async function interruptPanelReader(reader: boolean, running = false) {
    const resize = responsiveDock();
    await resize(1440);
    await mount(false, SESSION_ID, workspace, overlayKeys, [], undefined, running);
    await promptCommand('Full panel');
    await flushTimer();
    const field = element('.composer-input') as HTMLTextAreaElement;
    await typeDraft(field, 'Keep this draft');
    if (reader) await activate(chatToggle);
    await widthFrame();
    const target = element(reader ? '.workbench-scroll' : '.files-filter input');
    act(() => target.focus());
    expect(document.activeElement).toBe(target);
    const ask = (id: string) => native.agent!({ payload: {
      type: 'permission_requested', request: { id, session_id: SESSION_ID, action: 'read', target: 'src/app.tsx' },
    } });
    const resolve = (id: string) => native.agent!({ payload: { type: 'permission_resolved', request_id: id, decision: 'deny' } });
    await act(async () => {
      ask('first');
      // WebKit blurs the old control when the app frame becomes inert.
      // jsdom does not model that transition.
      target.blur();
    });
    expect(document.activeElement?.closest('[role="alertdialog"]')).not.toBeNull();
    return { field, target, resolve, ask, resize };
  }

  it.each(['reader', 'filter'])('restores the live Full panel %s after the last external approval', async mode => {
    const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
    try {
      const { field, target, ask, resolve } = await interruptPanelReader(mode === 'reader');
      await act(async () => ask('second'));
      await act(async () => resolve('first'));
      expect(document.activeElement?.closest('[role="alertdialog"]')).not.toBeNull();
      await act(async () => resolve('second'));
      await widthFrame();
      expect(document.activeElement).toBe(target);
      expect(field.value).toBe('Keep this draft');
      expect(native.invoke.mock.calls.some(([cmd]) => ['reply_permission', 'send_prompt', 'cancel_turn'].includes(cmd))).toBe(false);
    } finally {
      focus.mockRestore();
    }
  });

  it.each(['focus', 'selection', 'question', 'compact', 'background'])(
    'does not reclaim the Full panel reader after an approval is superseded by %s', async mode => {
      const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
      try {
        const { field, target, resolve, resize } = await interruptPanelReader(true);
        if (mode === 'compact') await resize(920);
        if (mode === 'background') {
          focus.mockReturnValue(false);
          act(() => { window.dispatchEvent(new Event('blur')); });
        }
        if (mode === 'question') await act(async () => native.question!({ payload: {
          id: 'q1', call_id: 'c1', session_id: SESSION_ID, created_at: 3,
          questions: [{ question: 'Continue?', options: [{ label: 'Proceed' }], multiple: false, custom: true }],
        } }));
        await act(async () => {
          resolve('first');
          if (mode === 'focus') field.focus();
          if (mode === 'selection') {
            const range = document.createRange();
            range.selectNodeContents(target);
            document.getSelection()!.removeAllRanges();
            document.getSelection()!.addRange(range);
          }
        });
        await widthFrame();
        expect(document.activeElement).not.toBe(target);
        if (mode === 'focus') expect(document.activeElement).toBe(field);
        if (mode === 'compact') expect(element(chatToggle)).toBeNull();
        if (mode === 'question') expect(element('[data-question-dock]')).not.toBeNull();
        if (mode === 'selection') expect(document.getSelection()!.toString()).toContain('Inspect this file');
        expect(field.value).toBe('Keep this draft');
      } finally {
        document.getSelection()!.removeAllRanges();
        focus.mockRestore();
        if (mode === 'background') act(() => { window.dispatchEvent(new Event('focus')); });
      }
    },
  );

  it.each(['replacement', 'switch'])('does not restore the Files filter into a different chat after %s', async mode => {
    const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
    try {
      const { target, resolve } = await interruptPanelReader(false, true);
      const normal = native.invoke.getMockImplementation()!;
      const current = mode === 'replacement' ? session({ created_at: session().created_at + 5, title: 'Other owner' }) : roots[1]!;
      native.invoke.mockImplementation(async (name, args) => name === 'bootstrap' ? snapshot({
        session: current, sessions: mode === 'replacement' ? [current, roots[1]!] : roots, workspace_path: workspace,
        messages: [userMessage('other', 'An unrelated request', 1, current.id)],
      }) : normal(name, args));
      await act(async () => native.agent!({ payload: {
        type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1,
      } }));
      await flushTimer();
      await act(async () => resolve('first'));
      await widthFrame();
      expect(element(chatToggle)).toBeNull();
      expect(element('[role="alertdialog"]')).toBeNull();
      expect(element('.workbench-scroll').textContent).toContain('An unrelated request');
      expect(document.activeElement).not.toBe(target);
      expect(native.invoke.mock.calls.some(([cmd]) => ['reply_permission', 'send_prompt'].includes(cmd))).toBe(false);
    } finally {
      focus.mockRestore();
    }
  });

  it('keeps the chat editor and Review note intact across Full panel chat shortcuts and palette commands', async () => {
    await responsiveDock()(1440);
    await mount(false, SESSION_ID, workspace, overlayKeys);
    await activate('[aria-label="Open Review tab"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    await promptCommand('Full panel');
    await widthFrame();
    const field = element('.composer-input') as HTMLTextAreaElement;
    await typeDraft(field, 'An unsent draft');
    field.setSelectionRange(2, 11, 'backward');
    const shown = () => element(chatToggle).getAttribute('aria-expanded');
    for (const init of [{ repeat: true }, { isComposing: true }, { keyCode: 229 }]) press(field, 'F4', init);
    expect(shown()).toBe('false');
    press(field, 'F4');
    await widthFrame();
    expect(shown()).toBe('true');
    expect(document.activeElement).toBe(field);
    await promptCommand('Hide chat');
    await widthFrame();
    expect(shown()).toBe('false');
    expect(document.activeElement).toBe(field);
    expect([field.value, field.selectionStart, field.selectionEnd, field.selectionDirection])
      .toEqual(['An unsent draft', 2, 11, 'backward']);
    await activate('[data-review-comment-button]');
    const note = element('[data-review-comment-input]') as HTMLTextAreaElement;
    await typeDraft(note, 'An unsaved Review comment');
    note.setSelectionRange(3, 12, 'backward');
    press(note, 'F4');
    expect(shown()).toBe('false');
    await shortcut('k', 'KeyK');
    expect(element(showChoice).textContent).toContain('F4');
    press(element('.palette-panel input'), 'F4');
    expect(shown()).toBe('false');
    await activate(showChoice);
    await widthFrame();
    expect(shown()).toBe('true');
    expect(document.activeElement).toBe(note);
    expect(element('[data-review-comment-input]')).toBe(note);
    expect([note.value, note.selectionStart, note.selectionEnd, note.selectionDirection])
      .toEqual(['An unsaved Review comment', 3, 12, 'backward']);
    expect(reviewChanges).toHaveBeenCalledTimes(1);
  });

  it('drops temporary chat visibility on a compact resize or a different owner', async () => {
    const resize = responsiveDock();
    await resize(1440);
    await mount(false, SESSION_ID, workspace, overlayKeys);
    await promptCommand('Full panel');
    await flushTimer();
    await activate(chatToggle);
    await widthFrame();
    expect(element('.has-panel-chat')).not.toBeNull();
    await resize(920);
    expect(element('.has-panel-chat')).toBeNull();
    expect(element(chatToggle)).toBeNull();
    expect(state()[0]).toBe('open');
    expect(document.activeElement).toBe(tabButton('files'));
    await resize(1440);
    await promptCommand('Full panel');
    expect(element(chatToggle).getAttribute('aria-expanded')).toBe('false');
    await activate(chatToggle);
    await widthFrame();
    await choose(SESSION_ID_2);
    expect(activeChat()).toBe(SESSION_ID_2);
    expect(element(chatToggle)).toBeNull();
    await promptCommand('Full panel');
    expect(element(chatToggle).getAttribute('aria-expanded')).toBe('false');
  });

  it.each(['full', 'compact', 'expanded', 'split', 'shown', 'deferred', 'rejection'])(
    'acknowledges a completion only after the panel reveals a verified chat (%s)', async mode => {
      const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
      try {
        const resize = responsiveDock();
        await resize(1440);
        await mount(false, SESSION_ID, workspace, overlayKeys, [], undefined, true);
        const ordinary = mode === 'split' || mode === 'shown';
        if (mode === 'expanded') {
          await activate('[data-dock-trigger="review"]');
          await act(async () => { await vi.dynamicImportSettled(); });
          await activate('[data-testid="review-expand-action"]');
        } else if (mode === 'split' || mode === 'compact' || mode === 'deferred') {
          await activate('[data-dock-toggle]');
          if (mode !== 'split') await resize(920);
        } else {
          await promptCommand('Full panel');
          if (mode === 'shown') await activate(chatToggle);
        }
        const normal = native.invoke.getMockImplementation()!;
        let release!: () => void;
        let reject!: (reason: Error) => void;
        native.invoke.mockImplementation(async (name, args) => {
          if (mode === 'rejection' && name === 'send_prompt') return new Promise((_, refuse) => { reject = refuse; });
          if (name !== 'bootstrap') return normal(name, args);
          if (mode === 'deferred') await new Promise<void>(resolve => { release = resolve; });
          return snapshot({
            session: roots[0], sessions: roots, workspace_path: workspace,
            messages: [userMessage('request', 'Inspect this file', 1, SESSION_ID),
              assistantMessage('result', [{ type: 'text', text: 'Completed the inspection' }], 2, SESSION_ID)],
          });
        });
        const unread = () => JSON.parse(localStorage.getItem(SESSION_STATE_STORAGE_KEY) ?? '{}').unread ?? [];
        await act(async () => native.agent!({ payload: {
          type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1,
        } }));
        await flushTimer();
        expect(unread()).toEqual(ordinary ? [] : [SESSION_ID]);
        if (mode === 'expanded') await activate('[data-testid="review-expand-action"]');
        if (mode === 'compact') await resize(1440);
        if (mode === 'deferred') {
          await resize(1440);
          expect(unread()).toEqual([SESSION_ID]);
          await act(async () => release());
        }
        if (mode === 'rejection') {
          const field = element('.composer-input') as HTMLTextAreaElement;
          await typeDraft(field, 'A second request');
          await act(async () => press(field, 'Enter'));
          expect(field.value).toBe('');
          await activate(chatToggle);
          expect(element('.has-panel-chat')).not.toBeNull();
          await act(async () => reject(new Error('Host rejected the follow-up')));
          expect(field.value).toBe('A second request');
        }
        if (mode === 'full') {
          await resize(920);
          expect(unread()).toEqual([SESSION_ID]);
          await resize(1440);
        }
        await widthFrame();
        expect(unread()).toEqual([]);
        expect(element('.workbench-scroll').textContent).toContain('Completed the inspection');
      } finally {
        focus.mockRestore();
      }
    },
  );

  it.each(['completed', 'error', 'max_steps', 'cancelled', 'muted', 'manual', 'background', 'palette', 'peer', 'delayed'])(
    'limits the Show chat indicator to the unread reply in this foreground panel (%s)', async mode => {
      const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
      try {
        await responsiveDock()(1440);
        if (mode === 'muted') localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ muted: [SESSION_ID] }));
        await mount(false, SESSION_ID, workspace, overlayKeys, [], undefined, true);
        if (mode === 'manual') {
          await activate('.session-header-actions');
          await act(async () => document.querySelector<HTMLButtonElement>('[data-session-action="unread"]')!.click());
        }
        await promptCommand('Full panel');
        await widthFrame();
        const button = element(chatToggle);
        expect(button.dataset.panelReply).toBeUndefined();
        const normal = native.invoke.getMockImplementation()!;
        let release!: () => void;
        native.invoke.mockImplementation(async (name, args) => {
          if (name !== 'bootstrap') return normal(name, args);
          if (mode === 'delayed') await new Promise<void>(resolve => { release = resolve; });
          return snapshot({
            session: roots[0], sessions: roots, workspace_path: workspace,
            messages: [userMessage('request', 'Inspect this file', 1, SESSION_ID),
              assistantMessage('result', [{ type: 'text', text: 'PRIVATE_REPLY' }], 2, SESSION_ID)],
          });
        });
        if (mode === 'background') {
          focus.mockReturnValue(false);
          act(() => { window.dispatchEvent(new Event('blur')); });
        }
        const reason = mode === 'error' || mode === 'max_steps' || mode === 'cancelled' ? mode : 'completed';
        await act(async () => native.agent!({ payload: {
          type: 'turn_finished', session_id: SESSION_ID, reason, steps: 1,
        } }));
        await widthFrame();
        if (mode === 'background') {
          expect(button.dataset.panelReply).toBeUndefined();
          focus.mockReturnValue(true);
          await act(async () => { window.dispatchEvent(new Event('focus')); });
        }
        if (mode === 'delayed') {
          expect(button.dataset.panelReply).toBeUndefined();
          await act(async () => release());
        }
        if (mode === 'peer') {
          expect(button.dataset.panelReply).toBe('unread');
          const key = SESSION_STATE_STORAGE_KEY;
          const raw = localStorage.getItem(key)!;
          act(() => {
            for (const newValue of ['{"unread":[]}', raw]) {
              const oldValue = localStorage.getItem(key);
              localStorage.setItem(key, newValue);
              window.dispatchEvent(new StorageEvent('storage', { key, oldValue, newValue, storageArea: localStorage }));
            }
          });
        }
        if (mode === 'palette') {
          await shortcut('k', 'KeyK');
          expect(button.dataset.panelReply).toBeUndefined();
          press(element('.palette-panel input'), 'Escape');
          await widthFrame();
        }
        const failed = reason === 'error' || reason === 'max_steps';
        const silent = mode === 'peer' || mode === 'manual' || mode === 'muted' || mode === 'cancelled';
        const note = failed ? 'Turn failed · Unread' : 'Unread response';
        expect(element(chatToggle)).toBe(button);
        expect(button.getAttribute('aria-label')).toBe('Show chat');
        expect(button.dataset.panelReply).toBe(silent ? undefined : failed ? 'failed' : 'unread');
        expect(button.getAttribute('aria-description')).toBe(silent ? null : note);
        expect(button.getAttribute('aria-keyshortcuts')).toBe('F4');
        if (!silent) expect(button.title).toContain(note);
        expect(button.outerHTML).not.toContain('PRIVATE_REPLY');
        expect(button.outerHTML).not.toContain(SESSION_ID);
        expect(button.outerHTML).not.toContain('Inspect this file');
        const field = element('.composer-input');
        act(() => field.focus());
        press(field, 'F4');
        await widthFrame();
        expect(button.getAttribute('aria-expanded')).toBe('true');
        expect(button.dataset.panelReply).toBeUndefined();
        expect(button.hasAttribute('aria-description')).toBe(false);
        expect(document.activeElement).toBe(field);
        press(field, 'F4');
        await widthFrame();
        expect(button.dataset.panelReply).toBeUndefined();
        expect(native.invoke.mock.calls.some(([cmd]) => ['send_prompt', 'reply_permission', 'cancel_turn'].includes(cmd))).toBe(false);
      } finally {
        focus.mockRestore();
      }
    },
  );

  it('limits Full panel activity to the current foreground chat outside modal UI', async () => {
    await responsiveDock()(1440);
    await mount(false, SESSION_ID, workspace, fullKeys, [], [
      userMessage('request', 'Synthetic task', 1, SESSION_ID),
      assistantMessage('response', [toolCallPart('call', 'PRIVATE_TOOL', {})], 2, SESSION_ID),
    ], true);
    await promptCommand('Full panel');
    await flushTimer();
    const activity = () => element('.workspace-dock-head .dock-activity');
    expect(activity().textContent).toBe('Using a tool');
    expect(activity().getAttribute('aria-live')).toBe('off');
    expect(element('.composer-status').textContent).toBe('Using a tool');
    expect(element('.composer-status').innerHTML).not.toContain('PRIVATE_TOOL');
    await shortcut('k', 'KeyK');
    expect(activity()).toBeNull();
    press(element('.palette-panel input'), 'Escape');
    await flushTimer();
    expect(activity().textContent).toBe('Using a tool');
    await choose(SESSION_ID_2);
    expect(activeChat()).toBe(SESSION_ID_2);
    await promptCommand('Full panel');
    await flushTimer();
    expect(element(exitFull)).not.toBeNull();
    expect(activity()).toBeNull();
  });

  it('returns from Full panel to the unsent draft and retains the newly selected tab', async () => {
    await responsiveDock()(1440);
    await mount(false, SESSION_ID, workspace, fullKeys);
    const field = element('.composer-input') as HTMLTextAreaElement;
    await typeDraft(field, 'Keep my unsubmitted draft');
    field.setSelectionRange(2, 11, 'backward');
    const before = localStorage.getItem(PREFS_STORAGE_KEY);
    await shortcut('k', 'KeyK');
    expect(element(fullChoice).textContent).toContain('F3');
    await activate(fullChoice);
    await flushTimer();
    expect(state()).toEqual(['open', 'files', 'false']);
    expect(document.activeElement).toBe(tabButton('files'));
    expect(element(exitFull).getAttribute('aria-keyshortcuts')).toBe('F3');
    expect(element('.workspace-body.has-full-panel')).not.toBeNull();
    expect(element('.workbench-viewport').hasAttribute('inert')).toBe(false);
    expect(element('.composer-input')).toBe(field);
    await activate('#dock-tab-browser');
    element(exitFull).focus();
    await activate(exitFull);
    await flushTimer();
    expect(state()).toEqual(['closed', 'browser', 'false']);
    expect(element('.is-panel-focused')).toBeNull();
    expect(document.activeElement).toBe(field);
    expect([field.value, field.selectionStart, field.selectionEnd, field.selectionDirection])
      .toEqual(['Keep my unsubmitted draft', 2, 11, 'backward']);
    expect(localStorage.getItem(PREFS_STORAGE_KEY)).toBe(before);
    press(field, 'F3');
    await flushTimer();
    expect(state()).toEqual(['open', 'browser', 'false']);
    press(tabButton('browser'), 'Escape');
    await flushTimer();
    expect(state()[0]).toBe('closed');
    expect(document.activeElement).toBe(field);
    expect(native.invoke.mock.calls.some(([name]) => ['stop_turn', 'send_prompt'].includes(name))).toBe(false);
  });

  it.each(['split', 'expanded', 'closed'])('leaves Full panel with the same live Review editor from %s', async mode => {
    await responsiveDock()(1440);
    await mount(false, SESSION_ID, workspace, fullKeys);
    if (mode === 'closed') {
      await promptCommand('Full panel');
      await flushTimer();
      await activate('#dock-tab-review');
    } else {
      await activate('[aria-label="Open Review tab"]');
    }
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    if (mode === 'expanded') await activate('[data-testid="review-expand-action"]');
    await activate('[data-review-comment-button]');
    const note = element('[data-review-comment-input]') as HTMLTextAreaElement;
    await typeDraft(note, 'Keep my unfinished comment');
    note.setSelectionRange(2, 11, 'backward');
    if (mode !== 'closed') {
      press(note, 'F3');
      expect(element(exitFull)).toBeNull();
      await promptCommand('Full panel');
      await widthFrame();
    }
    expect(document.activeElement).toBe(note);
    expect(state()).toEqual(['open', 'review', 'false']);
    expect(element(exitFull)).not.toBeNull();
    await promptCommand('Exit full panel');
    await widthFrame();
    expect(element(exitFull)).toBeNull();
    expect(state()).toEqual(['open', 'review', String(mode === 'expanded')]);
    expect(element('[data-review-comment-input]')).toBe(note);
    expect(document.activeElement).toBe(note);
    expect([note.value, note.selectionStart, note.selectionEnd, note.selectionDirection])
      .toEqual(['Keep my unfinished comment', 2, 11, 'backward']);
    expect(reviewChanges).toHaveBeenCalledTimes(1);
  });

  it('reveals the transcript for Find without hiding a live Full panel Review note', async () => {
    await responsiveDock()(1440);
    await mount(false, SESSION_ID, workspace, fullKeys);
    await promptCommand('Full panel');
    await flushTimer();
    await activate('#dock-tab-review');
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    await activate('[data-review-comment-button]');
    const note = element('[data-review-comment-input]') as HTMLTextAreaElement;
    await typeDraft(note, 'Keep writing through Find');
    note.setSelectionRange(2, 11, 'backward');
    element('.composer-input').focus();
    await shortcut('f', 'KeyF');
    await widthFrame();
    expect(element(exitFull)).toBeNull();
    expect(element('.session-find-bar')).not.toBeNull();
    expect(state()).toEqual(['open', 'review', 'false']);
    expect(element('[data-review-comment-input]')).toBe(note);
    expect([note.value, note.selectionStart, note.selectionEnd, note.selectionDirection])
      .toEqual(['Keep writing through Find', 2, 11, 'backward']);
  });

  it('keeps Full panel temporary across chat changes and observes a deliberate Split panel choice', async () => {
    await responsiveDock()(1440);
    await mount(true, SESSION_ID, workspace, fullKeys);
    await promptCommand('Full panel');
    await flushTimer();
    expect(element(exitFull)).not.toBeNull();
    await choose(SESSION_ID_2);
    expect(element(exitFull)).toBeNull();
    expect(state()[0]).toBe('closed');
    await choose(SESSION_ID);
    expect(state()[0]).toBe('closed');
    await promptCommand('Full panel');
    await flushTimer();
    await activate('#dock-tab-review');
    await promptCommand('Split panel');
    await widthFrame();
    expect(element(exitFull)).toBeNull();
    expect(state()).toEqual(['open', 'review', 'false']);
    await choose(SESSION_ID_2);
    await choose(SESSION_ID);
    expect(state()).toEqual(['open', 'review', 'false']);
  });

  it('lets Esc leave Full panel before a split dock and retires the extra layout on narrow windows', async () => {
    const resize = responsiveDock();
    await resize(1440);
    await mount(false, SESSION_ID, workspace, fullKeys);
    await activate('[aria-label="Open Inspector tab"]');
    const tab = tabButton('inspector');
    tab.focus();
    for (const init of [{ repeat: true }, { isComposing: true }, { keyCode: 229 }]) press(tab, 'F3', init);
    expect(element(exitFull)).toBeNull();
    press(tab, 'F3');
    expect(element(exitFull)).not.toBeNull();
    press(tab, 'Escape', { repeat: true });
    expect(element(exitFull)).not.toBeNull();
    press(tab, 'Escape');
    await widthFrame();
    expect(element(exitFull)).toBeNull();
    expect(state()).toEqual(['open', 'inspector', 'false']);
    expect(document.activeElement).toBe(tab);
    press(tab, 'F3');
    expect(element(exitFull)).not.toBeNull();
    element(exitFull).focus();
    await resize(940);
    await widthFrame();
    expect(element(exitFull)).toBeNull();
    expect(state()).toEqual(['open', 'inspector', 'false']);
    expect(document.activeElement).toBe(tab);
    await shortcut('k', 'KeyK');
    expect(element(fullChoice)).toBeNull();
  });

  it('sets explicit chat and split layouts without toggling twice or resetting the remembered panel', async () => {
    const resize = responsiveDock();
    await resize(1440);
    await mount(false, SESSION_ID, workspace, layoutKeys);
    const field = element('.composer-input') as HTMLTextAreaElement;
    await typeDraft(field, 'Keep this unsent draft');
    field.setSelectionRange(2, 10, 'backward');
    await shortcut('k', 'KeyK');
    expect(element(chatLayout).textContent).toContain('F8');
    expect(element(splitLayout).textContent).toContain('F2');
    await activate(splitLayout);
    await flushTimer();
    expect(state()).toEqual(['open', 'files', 'false']);
    await activate('[data-dock-tab-button="inspector"]');
    const tab = tabButton('inspector');
    tab.focus();
    press(tab, 'F2');
    await settle();
    expect(state()).toEqual(['open', 'inspector', 'false']);
    expect(document.activeElement).toBe(tab);
    await promptCommand('Chat only');
    await flushTimer();
    expect(state()[0]).toBe('closed');
    expect(document.activeElement).toBe(field);
    expect([field.value, field.selectionStart, field.selectionEnd, field.selectionDirection])
      .toEqual(['Keep this unsent draft', 2, 10, 'backward']);
    press(field, 'F8');
    expect(state()[0]).toBe('closed');
    await promptCommand('Split panel');
    await flushTimer();
    expect(state()).toEqual(['open', 'inspector', 'false']);
    expect(document.activeElement).toBe(tab);
    press(tab, 'F8');
    await settle();
    expect(state()[0]).toBe('closed');
    expect(native.invoke.mock.calls.some(([name]) => name === 'send_prompt')).toBe(false);
  });

  it('restores a wide Review through Split panel without replacing a pending note', async () => {
    const resize = responsiveDock();
    await resize(1440);
    await mount(false, SESSION_ID, workspace, layoutKeys);
    await activate('[aria-label="Open Review tab"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    await activate('[data-testid="review-expand-action"]');
    await activate('[data-review-comment-button]');
    const note = element('[data-review-comment-input]') as HTMLTextAreaElement;
    await typeDraft(note, 'An unfinished review');
    note.setSelectionRange(2, 9, 'backward');
    press(note, 'F2');
    press(note, 'F8');
    expect(state()).toEqual(['open', 'review', 'true']);
    await shortcut('k', 'KeyK');
    expect(element(chatLayout).getAttribute('aria-description')).toBe('Save or cancel the comment first');
    expect(element(splitLayout).getAttribute('aria-disabled')).not.toBe('true');
    await activate(splitLayout);
    await widthFrame();
    expect(state()).toEqual(['open', 'review', 'false']);
    expect(document.activeElement).toBe(note);
    expect([note.value, note.selectionStart, note.selectionEnd, note.selectionDirection])
      .toEqual(['An unfinished review', 2, 9, 'backward']);
    tabButton('review').focus();
    press(tabButton('review'), 'F8');
    expect(state()[0]).toBe('open');
    expect(element('[data-review-comment-input]')).toBe(note);
    expect(reviewChanges).toHaveBeenCalledTimes(1);
  });

  it('rechecks panel layout width and keyboard ownership before accepting a command', async () => {
    const resize = responsiveDock();
    await resize(1440);
    await mount(false, SESSION_ID, workspace, layoutKeys);
    const field = element('.composer-input') as HTMLTextAreaElement;
    field.focus();
    for (const init of [{ repeat: true }, { isComposing: true }, { keyCode: 229 }]) press(field, 'F2', init);
    expect(state()[0]).toBe('closed');
    await shortcut('k', 'KeyK');
    const search = element('.palette-search-input');
    press(search, 'F2');
    expect(state()[0]).toBe('closed');
    const choice = element(splitLayout);
    expect(choice).not.toBeNull();
    window.innerWidth = 1100;
    click(choice);
    expect(state()[0]).toBe('closed');
    await resize(1100);
    expect(element(chatLayout)).toBeNull();
    expect(element(splitLayout)).toBeNull();
    press(search, 'Escape');
    await widthFrame();
    field.focus();
    press(field, 'F2');
    expect(state()[0]).toBe('closed');
    await resize(1440);
    press(field, 'F2');
    await flushTimer();
    expect(state()).toEqual(['open', 'files', 'false']);
  });

  const dockChoice = '[role="option"][aria-label="Toggle workspace dock"]';
  it('restores the selected workspace panel from commands and an optional key, isolated from modal input', async () => {
    await mount(false, SESSION_ID, workspace, { toggleDock: ['F8'] });
    const toggle = element('.dock-toggle');
    expect(toggle.getAttribute('aria-keyshortcuts')).toBe('F8');
    expect(toggle.title).toBe('Open workspace dock — Files (F8)');
    const press = (init: KeyboardEventInit = {}) => act(async () => {
      document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', {
        key: 'F8', code: 'F8', bubbles: true, cancelable: true, ...init,
      }));
    });
    await press();
    expect(state().slice(0, 2)).toEqual(['open', 'files']);
    expect(toggle.title).toBe('Close workspace dock (F8)');
    await press({ repeat: true });
    await press({ isComposing: true });
    await press({ keyCode: 229 });
    await shortcut('k', 'KeyK');
    expect(element(dockChoice).textContent).toContain('F8');
    await press();
    expect(state().slice(0, 2)).toEqual(['open', 'files']);
    await activate(dockChoice);
    expect(state()[0]).toBe('closed');
    await activate('.dock-trigger[aria-label="Open Review tab"]');
    await press();
    expect(state()[0]).toBe('closed');
    expect(toggle.title).toBe('Open workspace dock — Review (F8)');
    await shortcut('k', 'KeyK');
    await activate(dockChoice);
    expect(state().slice(0, 2)).toEqual(['open', 'review']);
    expect(native.invoke.mock.calls.some(([name]) => ['send_prompt', 'load_session'].includes(name))).toBe(false);
  });

  it('keeps folded workspace actions keyboard accessible and restores the visible trigger after closing the dock', async () => {
    await mount(false);
    const more = element('.header-more');
    vi.spyOn(more, 'getClientRects').mockReturnValue({ length: 1 } as DOMRectList);
    act(() => {
      more.focus();
      more.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }));
    });
    expect(more.getAttribute('aria-expanded')).toBe('true');
    expect(document.activeElement).toBe(headerAction('files'));
    for (const id of ['files', 'review', 'browser', 'inspector', 'dock', 'workers', 'artifacts',
      'back', 'forward', 'project', 'commands', 'undo', 'redo']) {
      expect(headerAction(id), id).toBeTruthy();
    }
    await act(async () => headerAction('files')!.click());
    expect(state().slice(0, 2)).toEqual(['open', 'files']);
    expect(more.getAttribute('aria-expanded')).toBe('false');
    await activate('[data-dock-close]');
    await act(async () => { await new Promise<void>((done) => requestAnimationFrame(() => done())); });
    expect(state()[0]).toBe('closed');
    expect(document.activeElement).toBe(more);

    // A wider column already shows the dock and navigation buttons.
    for (const selector of ['.dock-trigger-group', '.session-navigation', '.session-crumb-project']) {
      vi.spyOn(element(selector), 'getClientRects').mockReturnValue({ length: 1 } as DOMRectList);
    }
    await activate('.header-more');
    for (const id of ['files', 'review', 'browser', 'inspector', 'dock', 'back', 'forward', 'project']) {
      expect(headerAction(id), id).toBeNull();
    }
    expect(headerAction('commands')).toBeTruthy();
    expect(headerAction('undo')?.disabled).toBe(false);
  });

  it('retires a compact menu on chat change and ignores its stale actions even upon return', async () => {
    await mount(false);
    await activate('.header-more');
    const menu = getContextMenuRequest();
    const saved = menu?.sections.flatMap((section) => section.items);
    const undo = saved?.find((item) => item.id === 'undo');
    const files = saved?.find((item) => item.id === 'files');
    expect(undo?.enabled).toBe(true);
    expect(files).toBeTruthy();
    await choose(SESSION_ID_2);
    expect(activeChat()).toBe(SESSION_ID_2);
    expect(getContextMenuRequest()).toBeNull();
    await choose(SESSION_ID);
    expect(activeChat()).toBe(SESSION_ID);
    const count = native.invoke.mock.calls.length;
    await act(async () => { await files!.onSelect(); await undo!.onSelect(); });
    expect(native.invoke.mock.calls.length).toBe(count);
    expect(state()[0]).toBe('closed');
  });

  it('preserves the read-only worker restrictions in the compact menu', async () => {
    await mount(false, CHILD_SESSION_ID);
    await activate('.header-more');
    expect(headerAction('undo')?.disabled).toBe(true);
    expect(headerAction('redo')?.disabled).toBe(true);
    expect(headerAction('artifacts')).toBeNull();
    expect(headerAction('workers')).toBeTruthy();
  });

  const activeChat = () => element('[role="tab"][aria-selected="true"][data-tab-id]')?.dataset.sessionId;
  const closeChoice = '[role="option"][aria-label="Close session tab"]';
  async function closeKey(direct: boolean, options: KeyboardEventInit = {}, target: EventTarget = window) {
    const event = new KeyboardEvent('keydown', {
      key: 'w', code: 'KeyW', ctrlKey: true, altKey: direct, bubbles: true, cancelable: true, ...options,
    });
    await act(async () => { target.dispatchEvent(event); });
    return event;
  }

  async function fileHistory(paths = ['alpha.ts', 'beta.ts', 'gamma.ts'], keymap?: Record<string, string[]>) {
    localStorage.setItem(FILE_TABS_KEY, JSON.stringify([
      { workspace: '/different', root: SESSION_ID, paths: [], active: null, closed: ['secret.ts'] },
      { workspace, root: SESSION_ID_2, paths: [], active: null, closed: ['other.ts'] },
      { workspace, root: SESSION_ID, paths, active: paths[0], closed: [] },
    ]));
    await mount(false, SESSION_ID, workspace, keymap);
    const normal = native.invoke.getMockImplementation()!;
    const reads: string[] = [];
    let respond: ((path: string) => Promise<string>) | undefined;
    native.invoke.mockImplementation(async (name, args) => {
      if (name !== 'read_workspace_file') return normal(name, args);
      expect(args.viewerWorkspace).toBe(workspace);
      reads.push(args.path);
      const path = respond ? await respond(args.path) : args.path;
      return { path, name: path, dir: '', content: 'live ' + path, size: 5 + path.length, extension: 'ts',
        language: 'TypeScript', binary: false, truncated: false, mtime_ms: 1,
        copy_ticket: '88888888-1111-4111-8111-111111111111' };
    });
    await choose(SESSION_ID_2);
    await closeKey(true);
    await activate('.dock-trigger[aria-label="Open Files tab"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await flushTimer();
    const label = (path: string) => element('.dock-file-label[title$="' + path + '"]');
    const remove = (path: string) => {
      const button = label(path);
      act(() => button.focus());
      press(button, 'Delete');
    };
    return { label, remove, reads, reply(fn?: typeof respond) { respond = fn; },
      saved: () => loadFileTabs().find(item => item.root === SESSION_ID && item.workspace === workspace)! };
  }

  async function reopenKey(target: Element, changes: KeyboardEventInit = {}) {
    const event = new KeyboardEvent('keydown', {
      key: 't', code: 'KeyT', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true, ...changes,
    });
    await act(async () => { target.dispatchEvent(event); });
    await act(async () => { await vi.dynamicImportSettled(); });
    return event;
  }

  it.each([1440, 840])('closes the focused file only and reopens it immediately at %ipx', async width => {
    const resize = responsiveDock();
    await resize(width);
    const { label, reads, saved } = await fileHistory();
    const beta = label('beta.ts');
    act(() => beta.focus());
    await closeKey(false, {}, label('alpha.ts'));
    await closeKey(false, { repeat: true }, beta);
    await closeKey(false, { isComposing: true }, beta);
    expect(saved().closed).toEqual([]);
    expect((await closeKey(false, {}, beta)).defaultPrevented).toBe(true);
    expect(state()[0]).toBe('open');
    expect(document.activeElement).toBe(label('gamma.ts'));
    expect(saved()).toMatchObject({ active: 'alpha.ts', paths: ['alpha.ts', 'gamma.ts'], closed: ['beta.ts'] });
    expect(reads).toEqual([]);
    await reopenKey(document.activeElement!);
    expect(saved()).toMatchObject({ active: 'beta.ts', paths: ['alpha.ts', 'gamma.ts', 'beta.ts'], closed: [] });
    expect(reads).toEqual(['beta.ts']);
    expect(activeChat()).toBe(SESSION_ID);
    if (width <= 1100) {
      expect(element('.file-tab-label[aria-selected=true]').getAttribute('aria-label')).toBe('beta.ts');
    } else {
      expect(element('.source-snapshot .file-viewer-code').textContent).toContain('live beta.ts');
    }
  });

  it('closes the label under focus independently of a displayed source and closes that source from code', async () => {
    const { label, reads, saved } = await fileHistory();
    await act(async () => label('beta.ts').click());
    await act(async () => { await vi.dynamicImportSettled(); });
    const code = element('.source-snapshot .file-viewer-code');
    const close = element('.dock-file-close[aria-label="Close gamma.ts"]');
    act(() => close.focus());
    await closeKey(false, {}, close);
    expect(saved()).toMatchObject({ active: 'beta.ts', paths: ['alpha.ts', 'beta.ts'], closed: ['gamma.ts'] });
    expect(element('.source-snapshot .file-viewer-code')).toBe(code);
    act(() => code.focus());
    await closeKey(false, {}, code);
    expect(saved()).toMatchObject({ active: 'alpha.ts', paths: ['alpha.ts'], closed: ['beta.ts', 'gamma.ts'] });
    expect(reads).toEqual(['beta.ts']);
    expect(state()[0]).toBe('open');
    await reopenKey(document.activeElement!);
    expect(saved()).toMatchObject({ active: 'beta.ts', paths: ['alpha.ts', 'beta.ts'], closed: ['gamma.ts'] });
    expect(reads).toEqual(['beta.ts', 'beta.ts']);
    expect(activeChat()).toBe(SESSION_ID);
  });

  it('honors a remapped close, keeps the empty Files panel and guards against another immediate close', async () => {
    const { label, reads, saved } = await fileHistory(['alpha.ts'], { closeTab: ['Mod+Shift+Y'] });
    const first = label('alpha.ts');
    act(() => first.focus());
    await closeKey(false, {}, first);
    expect(saved().paths).toEqual(['alpha.ts']);
    const now = vi.spyOn(performance, 'now').mockReturnValue(1000);
    const close = () => closeKey(false, { key: 'y', code: 'KeyY', shiftKey: true }, document.activeElement!);
    try {
      await close();
      expect(document.activeElement).toBe(tabButton('files'));
      expect(saved()).toMatchObject({ active: null, paths: [], closed: ['alpha.ts'] });
      now.mockReturnValue(1300);
      await close();
      expect(state()[0]).toBe('open');
      now.mockReturnValue(1850);
      await close();
      expect(state()[0]).toBe('closed');
      expect(activeChat()).toBe(SESSION_ID);
      expect(reads).toEqual([]);
    } finally {
      now.mockRestore();
    }
  });

  it('respects a disabled file close and retains direct session close on the same focused label', async () => {
    const { label, saved } = await fileHistory(['alpha.ts'], { closeTab: [] });
    const first = label('alpha.ts');
    act(() => first.focus());
    await closeKey(false, {}, first);
    expect(saved().paths).toEqual(['alpha.ts']);
    expect(state()[0]).toBe('open');
    await closeKey(true, {}, first);
    expect(element('[role=tab][data-tab-id]')).toBeNull();
    expect(saved().paths).toEqual(['alpha.ts']);
  });

  it('dismisses a temporary source without saving it or recording a closed file', async () => {
    const { reads } = await previewTree();
    const code = element('.source-snapshot .file-viewer-code');
    act(() => code.focus());
    await closeKey(false, {}, code);
    expect(element('.source-snapshot')).toBeNull();
    expect(state()[0]).toBe('open');
    expect(loadFileTabs()).toEqual([]);
    expect(reads).toEqual(['src/app.tsx']);
    expect(document.activeElement).toBe(tabButton('files'));
  });

  it('reopens only the focused file history and leaves the closed chat available from the composer', async () => {
    const { label, remove, reads, saved } = await fileHistory();
    remove('beta.ts');
    const next = label('gamma.ts');
    expect(document.activeElement).toBe(next);
    expect(saved()).toMatchObject({ paths: ['alpha.ts', 'gamma.ts'], closed: ['beta.ts'] });
    await reopenKey(label('alpha.ts'));
    await reopenKey(next, { repeat: true });
    await reopenKey(next, { isComposing: true });
    expect(reads).toEqual([]);
    expect((await reopenKey(next)).defaultPrevented).toBe(true);
    expect(reads).toEqual(['beta.ts']);
    expect(saved()).toMatchObject({ paths: ['alpha.ts', 'gamma.ts', 'beta.ts'], active: 'beta.ts', closed: [] });
    expect(element('.source-snapshot .file-viewer-code').textContent).toContain('live beta.ts');
    expect(activeChat()).toBe(SESSION_ID);
    remove('alpha.ts');
    const code = element('.source-snapshot .file-viewer-code');
    act(() => code.focus());
    await reopenKey(code);
    expect(reads).toEqual(['beta.ts', 'alpha.ts']);
    expect(activeChat()).toBe(SESSION_ID);
    remove('gamma.ts');
    const composer = element('.composer-input');
    act(() => composer.focus());
    await reopenKey(composer);
    expect(activeChat()).toBe(SESSION_ID_2);
    expect(saved().closed).toEqual(['gamma.ts']);
    expect(reads).toEqual(['beta.ts', 'alpha.ts']);
  });

  it('retries failed or mismatched responses, drops stale focus and honors rebindings with an empty strip', async () => {
    const { remove, reads, saved, reply } = await fileHistory(['beta.ts'], { reopenClosedTab: ['Mod+Shift+Y'] });
    remove('beta.ts');
    const trigger = tabButton('files');
    expect(document.activeElement).toBe(trigger);
    const reopen = () => reopenKey(trigger, { key: 'y', code: 'KeyY' });
    await reopenKey(trigger);
    expect(reads).toEqual([]);
    reply(async () => { throw new Error('private file details'); });
    await reopen();
    expect(container.textContent).not.toContain('private file details');
    expect(saved().closed).toEqual(['beta.ts']);
    reply(async () => 'unexpected.ts');
    await reopen();
    expect(saved().closed).toEqual(['beta.ts']);
    let release!: (path: string) => void;
    reply(() => new Promise(resolve => { release = resolve; }));
    await reopen();
    await reopen();
    const composer = element('.composer-input');
    await act(async () => { composer.focus(); release('beta.ts'); });
    expect(document.activeElement).toBe(composer);
    expect(saved().closed).toEqual(['beta.ts']);
    expect(reads).toEqual(['beta.ts', 'beta.ts', 'beta.ts']);
    reply();
    act(() => trigger.focus());
    await reopen();
    expect(saved()).toMatchObject({ active: 'beta.ts', paths: ['beta.ts'], closed: [] });
    expect(activeChat()).toBe(SESSION_ID);
  });

  it('discards a reopen that finishes in a different chat without changing either history', async () => {
    const { remove, reads, reply, saved } = await fileHistory();
    remove('beta.ts');
    let release!: (path: string) => void;
    reply(() => new Promise(resolve => { release = resolve; }));
    await reopenKey(document.activeElement!);
    expect(reads).toEqual(['beta.ts']);
    await choose(SESSION_ID_2);
    await act(async () => release('beta.ts'));
    expect(activeChat()).toBe(SESSION_ID_2);
    expect(element('.source-snapshot')).toBeNull();
    expect(element('.file-viewer-panel')).toBeNull();
    expect(saved().closed).toEqual(['beta.ts']);
    expect(loadFileTabs().find(row => row.root === SESSION_ID_2)?.closed).toEqual(['other.ts']);
  });

  it('uses one live read per compact reopen and keeps the viewer on its existing file after failure', async () => {
    const resize = responsiveDock();
    await resize(840);
    const { remove, reads, saved, reply } = await fileHistory();
    remove('alpha.ts');
    remove('beta.ts');
    await reopenKey(document.activeElement!);
    const active = () => element('.file-tab-label[aria-selected=true]');
    expect(active().getAttribute('aria-label')).toBe('beta.ts');
    expect(saved().closed).toEqual(['alpha.ts']);
    reply(async () => { throw new Error('missing'); });
    await reopenKey(active());
    expect(saved().closed).toEqual(['alpha.ts']);
    expect(active().getAttribute('aria-label')).toBe('beta.ts');
    reply();
    await reopenKey(active());
    expect(reads).toEqual(['beta.ts', 'alpha.ts', 'alpha.ts']);
    expect(saved().closed).toEqual([]);
    expect(active().getAttribute('aria-label')).toBe('alpha.ts');
    expect(activeChat()).toBe(SESSION_ID);
  });

  it('closes the side panel first, or the session directly, and reopens the original chat', async () => {
    await mount(false);
    await choose(SESSION_ID_2);
    await activate('.dock-trigger[aria-label="Open Files tab"]');
    const composer = element('.composer-input');
    expect(activeChat()).toBe(SESSION_ID_2);
    expect((await closeKey(false, {}, composer)).defaultPrevented).toBe(true);
    expect(state()[0]).toBe('closed');
    expect(activeChat()).toBe(SESSION_ID_2);
    await activate('.dock-toggle');
    expect((await closeKey(true, { repeat: true }, composer)).defaultPrevented).toBe(true);
    expect((await closeKey(true, { isComposing: true }, composer)).defaultPrevented).toBe(false);
    expect((await closeKey(true, { key: 'Dead' }, composer)).defaultPrevented).toBe(false);
    const altGr = new KeyboardEvent('keydown', {
      key: 'ŵ', code: 'KeyW', ctrlKey: true, altKey: true, bubbles: true, cancelable: true,
    });
    Object.defineProperty(altGr, 'getModifierState', { value: (key: string) => key === 'AltGraph' });
    await act(async () => { composer.dispatchEvent(altGr); });
    expect(altGr.defaultPrevented).toBe(false);
    expect(activeChat()).toBe(SESSION_ID_2);
    expect((await closeKey(true, {}, composer)).defaultPrevented).toBe(true);
    expect(state()).toEqual(['open', 'files', 'false']);
    expect(activeChat()).toBe(SESSION_ID);
    expect(container.querySelectorAll('[role="tab"][data-tab-id]')).toHaveLength(1);
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', {
        key: 't', code: 'KeyT', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
      }));
    });
    expect(activeChat()).toBe(SESSION_ID_2);
    const now = vi.spyOn(performance, 'now').mockReturnValue(1000);
    try {
      await closeKey(false);
      expect(state()[0]).toBe('closed');
      expect(activeChat()).toBe(SESSION_ID_2);
      // Releasing and pressing the modifier alone leaves the guard armed.
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Control', ctrlKey: true }));
      now.mockReturnValue(1499);
      await closeKey(false);
      expect(activeChat()).toBe(SESSION_ID_2);
      now.mockReturnValue(1800);
      await closeKey(false);
      expect(activeChat()).toBe(SESSION_ID_2);
      now.mockReturnValue(2300);
      await closeKey(false);
      expect(activeChat()).toBe(SESSION_ID);
    } finally {
      now.mockRestore();
    }
  });

  it.each(['pointerdown', 'blur', 'keydown', 'direct'])('allows a deliberate close after %s', async (intent) => {
    await mount(false);
    await choose(SESSION_ID_2);
    await activate('.dock-trigger[aria-label="Open Files tab"]');
    await closeKey(false);
    expect(activeChat()).toBe(SESSION_ID_2);
    await act(async () => {
      if (intent === 'keydown') window.dispatchEvent(new KeyboardEvent('keydown', { key: 'x' }));
      else if (intent !== 'direct') window.dispatchEvent(new Event(intent));
    });
    await closeKey(intent === 'direct');
    expect(activeChat()).toBe(SESSION_ID);
  });

  it('keeps unsaved Review text on both close bindings and disables the direct palette item', async () => {
    await mount(false);
    await choose(SESSION_ID_2);
    await activate('.dock-trigger[aria-label="Open Review tab"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await activate('[data-review-comment-button]');
    const field = element('[data-review-comment-input]') as HTMLTextAreaElement;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, 'Pending note');
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
    for (const direct of [false, true]) {
      await closeKey(direct, {}, field);
      expect(state()[0]).toBe('open');
      expect(activeChat()).toBe(SESSION_ID_2);
      expect((element('[data-review-comment-input]') as HTMLTextAreaElement).value).toBe('Pending note');
    }
    await shortcut('k', 'KeyK');
    expect(element(closeChoice).getAttribute('aria-disabled')).toBe('true');
    expect(element(dockChoice).getAttribute('aria-disabled')).toBe('true');
    expect(element(dockChoice).getAttribute('aria-description')).toBe('Save or cancel the comment first');
    expect(element(closeChoice).getAttribute('aria-description')).toBe('Save or cancel the comment first');
    await activate(closeChoice);
    await shortcut('k', 'KeyK');
    expect(activeChat()).toBe(SESSION_ID_2);
    expect((element('[data-review-comment-input]') as HTMLTextAreaElement).value).toBe('Pending note');
    await activate('[data-review-comment-action="save-comment"]');
    await shortcut('k', 'KeyK');
    expect(element(closeChoice).textContent).toContain('Ctrl+Alt+W');
    await activate(closeChoice);
    expect(activeChat()).toBe(SESSION_ID);
    expect(state()[0]).toBe('open');
    expect(state()[1]).toBe('review');
    expect(native.invoke.mock.calls.some(([name]) => ['send_prompt', 'delete_session', 'cancel_turn'].includes(name))).toBe(false);
  });

  it.each([
    ['files', false], ['review', false], ['files', true], ['review', true],
  ] as const)('reveals a selected session under a compact %s drawer (memory %s)', async (tab, memory) => {
    const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
    try {
      const resize = responsiveDock();
      await resize(1100);
      localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ unread: [SESSION_ID_2] }));
      const remembered = { workspace, session: SESSION_ID_2, tab, open: true };
      if (memory) writeChatDocks([remembered]);
      await mount(memory);
      const first = element('.composer-input') as HTMLTextAreaElement;
      await typeDraft(first, 'Keep the original draft');
      if (!memory) {
        await activate('[data-dock-trigger="' + tab + '"]');
        await act(async () => { await vi.dynamicImportSettled(); });
        expect(first.closest('[inert]')).not.toBeNull();
      }
      await choose(SESSION_ID_2);
      await flushTimer();
      expect(activeChat()).toBe(SESSION_ID_2);
      expect(state()).toEqual(['closed', tab, 'false']);
      expect(element('.workbench-scroll').closest('[inert]')).toBeNull();
      const second = element('.composer-input') as HTMLTextAreaElement;
      expect(second.value).toBe('');
      expect(document.activeElement).toBe(second);
      expect(JSON.parse(localStorage.getItem(SESSION_STATE_STORAGE_KEY) ?? '{}').unread ?? []).toEqual([]);
      if (memory) expect(readChatDocks()).toEqual([remembered]);
      await shortcut('[', 'BracketLeft');
      await flushTimer();
      expect(activeChat()).toBe(SESSION_ID);
      expect((element('.composer-input') as HTMLTextAreaElement).value).toBe('Keep the original draft');
      await resize(1101);
      await shortcut(']', 'BracketRight');
      await flushTimer();
      expect(activeChat()).toBe(SESSION_ID_2);
      expect(state()).toEqual([memory ? 'open' : 'closed', tab, 'false']);
      expect(element('.workbench-scroll').closest('[inert]')).toBeNull();
    } finally {
      focus.mockRestore();
    }
  });

  it.each(['files', 'review', 'browser', 'inspector'] as const)('hands focus from a compact %s tab to the selected chat by key', async tab => {
    const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
    try {
      const resize = responsiveDock();
      await resize(1000);
      await mount(false);
      await choose(SESSION_ID_2);
      await choose(SESSION_ID);
      await activate('[data-dock-trigger="' + tab + '"]');
      await act(async () => { await vi.dynamicImportSettled(); });
      await flushTimer();
      act(() => tabButton(tab).focus());
      expect(document.activeElement).toBe(tabButton(tab));
      await shortcut('2', 'Digit2');
      await flushTimer();
      expect(activeChat()).toBe(SESSION_ID_2);
      expect(state()).toEqual(['closed', tab, 'false']);
      expect(document.activeElement).toBe(element('.composer-input'));
      await typeDraft(element('.composer-input') as HTMLTextAreaElement, 'A different draft');
      await shortcut('1', 'Digit1');
      await flushTimer();
      expect(activeChat()).toBe(SESSION_ID);
      expect((element('.composer-input') as HTMLTextAreaElement).value).toBe('');
    } finally {
      focus.mockRestore();
    }
  });

  it.each(['browser', 'inspector'] as const)('reveals a reselected chat under compact %s without loading it again', async tab => {
    const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
    try {
      const resize = responsiveDock();
      await resize(990);
      const unread = () => JSON.parse(localStorage.getItem(SESSION_STATE_STORAGE_KEY) ?? '{}').unread;
      localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ unread: [SESSION_ID_2] }));
      await mount(false);
      const field = element('.composer-input') as HTMLTextAreaElement;
      await typeDraft(field, 'Do not send this');
      await activate('.session-row-wrap[data-session-id="' + SESSION_ID + '"] .session-row-actions');
      await act(async () => document.querySelector<HTMLButtonElement>('[data-session-action="unread"]')!.click());
      await activate('[data-dock-trigger="' + tab + '"]');
      await act(async () => { await vi.dynamicImportSettled(); });
      await flushTimer();
      expect(field.closest('[inert]')).not.toBeNull();
      expect(unread()).toContain(SESSION_ID);
      const start = native.invoke.mock.calls.length;
      await choose(SESSION_ID);
      await flushTimer();
      expect(activeChat()).toBe(SESSION_ID);
      expect(state()).toEqual(['closed', tab, 'false']);
      expect(field.closest('[inert]')).toBeNull();
      expect(document.activeElement).toBe(field);
      expect(field.value).toBe('Do not send this');
      expect(unread()).toEqual([SESSION_ID_2]);
      expect(native.invoke.mock.calls.slice(start).some(([name]) =>
        ['load_session', 'open_session_anywhere', 'browser_close_all', 'browser_navigate', 'send_prompt'].includes(name))).toBe(false);
    } finally {
      focus.mockRestore();
    }
  });

  it.each(['reject', 'replacement', 'new focus', 'switch drawer', 'blur', 'browser edit'])(
    'leaves a compact drawer and unread mark intact on a superseded chat entry (%s)', async mode => {
      const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
      try {
        const resize = responsiveDock();
        await resize(950);
        localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ unread: [SESSION_ID_2] }));
        await mount(false);
        const tab = mode === 'browser edit' ? 'browser' : 'files';
        await activate('[data-dock-trigger="' + tab + '"]');
        await act(async () => { await vi.dynamicImportSettled(); });
        await flushTimer();
        const normal = native.invoke.getMockImplementation()!;
        let release!: () => void;
        native.invoke.mockImplementation(async (name, args) => {
          if (name !== 'load_session') return normal(name, args);
          await new Promise<void>(resolve => { release = resolve; });
          if (mode === 'reject') throw new Error('Could not load this session.');
          if (mode === 'replacement') {
            const replaced = { ...roots[1]!, created_at: roots[1]!.created_at + 1 };
            return snapshot({ session: replaced, sessions: [roots[0]!, replaced], workspace_path: workspace,
              messages: [userMessage('replacement', 'Another session', 1, SESSION_ID_2)] });
          }
          return normal(name, args);
        });
        await choose(SESSION_ID_2);
        expect(release).toBeTypeOf('function');
        expect(state()).toEqual(['open', tab, 'false']);
        const address = element('[data-browser-url]') as HTMLInputElement;
        if (mode === 'browser edit') act(() => {
          address.focus();
          Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(address, 'another.local');
          address.dispatchEvent(new Event('input', { bubbles: true }));
          address.setSelectionRange(1, 5);
        });
        if (mode === 'new focus') act(() => element('.files-filter input').focus());
        if (mode === 'switch drawer') await activate('#dock-tab-review');
        if (mode === 'blur') act(() => { window.dispatchEvent(new Event('blur')); });
        await act(async () => { release(); });
        await flushTimer();
        expect(native.invoke).toHaveBeenCalledWith('load_session', {
          sessionId: SESSION_ID_2, target: { workspace, parent_id: null, created_at: roots[1]!.created_at },
        });
        expect(activeChat()).toBe(mode === 'reject' || mode === 'replacement' ? SESSION_ID : SESSION_ID_2);
        if (mode === 'replacement') expect(container.textContent).not.toContain('Another session');
        expect(state()).toEqual(['open', mode === 'switch drawer' ? 'review' : tab, 'false']);
        if (mode === 'browser edit') {
          expect(document.activeElement).toBe(address);
          expect([address.value, address.selectionStart, address.selectionEnd]).toEqual(['another.local', 1, 5]);
        }
        expect(element('.workbench-scroll').closest('[inert]')).not.toBeNull();
        expect(JSON.parse(localStorage.getItem(SESSION_STATE_STORAGE_KEY) ?? '{}').unread).toEqual([SESSION_ID_2]);
      } finally {
        focus.mockRestore();
      }
    });

  it.each(['close', 'widen', 'refocus', 'peer', 'manual', 'sidebar', 'pointer', 'number', 'pending note'])(
    'keeps the opening read behind a remembered compact drawer until a real visit (%s)', async mode => {
      const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
      try {
        const resize = responsiveDock();
        await resize(995);
        const key = SESSION_STATE_STORAGE_KEY;
        const unread = () => JSON.parse(localStorage.getItem(key) ?? '{}').unread ?? [];
        const original = JSON.stringify({ unread: [SESSION_ID, SESSION_ID_2] });
        localStorage.setItem(key, original);
        const tab = mode === 'pending note' || mode === 'number' || mode === 'widen' ? 'review' : 'files';
        const remembered = { workspace, session: SESSION_ID, tab, open: true } as const;
        writeChatDocks([remembered]);
        await mount(true);
        await flushTimer();
        expect(activeChat()).toBe(SESSION_ID);
        expect(state()).toEqual(['open', tab, 'false']);
        expect(element('.workbench-scroll').closest('[inert]')).not.toBeNull();
        expect(unread()).toEqual([SESSION_ID, SESSION_ID_2]);
        if (mode === 'peer') {
          for (const newValue of [JSON.stringify({ unread: [SESSION_ID_2] }), original]) {
            const oldValue = localStorage.getItem(key);
            localStorage.setItem(key, newValue);
            await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key, oldValue, newValue })); });
          }
        } else if (mode === 'manual') {
          const item = '.session-row-wrap[data-session-id="' + SESSION_ID + '"] .session-row-actions';
          for (let index = 0; index < 2; index++) {
            await activate(item);
            await act(async () => document.querySelector<HTMLButtonElement>('[data-session-action="unread"]')!.click());
          }
        }
        if (mode === 'refocus') act(() => { window.dispatchEvent(new Event('blur')); });
        const deliberate = mode === 'sidebar' || mode === 'pointer' || mode === 'number';
        if (mode === 'pending note') {
          await activate('[data-review-comment-button]');
          const note = element('[data-review-comment-input]') as HTMLTextAreaElement;
          await typeDraft(note, 'This is still being drafted');
          note.setSelectionRange(2, 7);
          act(() => element('.session-row[data-session-id="' + SESSION_ID + '"]').focus());
          await choose(SESSION_ID);
          expect(document.activeElement).toBe(note);
          expect([note.selectionStart, note.selectionEnd]).toEqual([2, 7]);
          await shortcut('1', 'Digit1');
          await flushTimer();
          expect(state()).toEqual(['open', 'review', 'false']);
          expect(element('[data-review-comment-input]')).toBe(note);
          expect(note.value).toBe('This is still being drafted');
          expect(unread()).toEqual([SESSION_ID, SESSION_ID_2]);
          return;
        }
        if (mode === 'sidebar') await choose(SESSION_ID);
        else if (mode === 'pointer') await act(async () => {
          const row = element('.session-row[data-session-id="' + SESSION_ID + '"]');
          row.focus();
          row.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, detail: 1 }));
        });
        else if (mode === 'number') await shortcut('1', 'Digit1');
        else if (mode === 'widen') await resize(1101);
        else await activate('[data-dock-close]');
        await flushTimer();
        expect(element('.workbench-scroll').closest('[inert]')).toBeNull();
        expect(state()).toEqual([mode === 'widen' ? 'open' : 'closed', tab, 'false']);
        if (deliberate) {
          expect(document.activeElement).toBe(element('.composer-input'));
          expect(readChatDocks()).toEqual([remembered]);
        }
        if (mode === 'refocus') {
          expect(unread()).toEqual([SESSION_ID, SESSION_ID_2]);
          await act(async () => { window.dispatchEvent(new Event('focus')); });
          await flushTimer();
        }
        expect(unread().includes(SESSION_ID_2)).toBe(true);
        expect(unread().includes(SESSION_ID)).toBe(mode === 'peer' || mode === 'manual');
        expect(native.invoke.mock.calls.some(([name]) =>
          ['load_session', 'open_session_anywhere', 'send_prompt', 'delete_session', 'cancel_turn'].includes(name))).toBe(false);
      } finally {
        focus.mockRestore();
      }
    });

  it('keeps the shared Files tab and ignores old per-chat preferences by default', async () => {
    writeChatDocks([{ workspace, session: SESSION_ID_2, tab: 'review', open: true }]);
    await mount(false);
    await activate('.dock-trigger[aria-label="Open Files tab"]');
    await choose(SESSION_ID_2);
    expect(state()).toEqual(['open', 'files', 'false']);
    expect(reviewChanges).not.toHaveBeenCalled();
    expect(readWorkspaceDockTab()).toBe('files');
  });

  it('restores each panel on Back and Forward, resetting expansion without taking keyboard focus', async () => {
    await mount(true);
    await activate('.dock-trigger[aria-label="Open Files tab"]');
    await choose(SESSION_ID_2);
    expect(state()).toEqual(['closed', '', 'false']);
    await activate('.dock-trigger[aria-label="Open Review tab"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await activate('[data-testid="review-expand-action"]');
    expect(state()).toEqual(['open', 'review', 'true']);
    await shortcut('[', 'BracketLeft');
    expect(state()).toEqual(['open', 'files', 'false']);
    await shortcut(']', 'BracketRight');
    await flushTimer();
    expect(state()).toEqual(['open', 'review', 'false']);
    expect(document.activeElement === tabButton('review')).toBe(false);
    expect(element('.review-diff-path').textContent).toContain('src/second.ts');
    press(tabButton('review'), 'ArrowLeft');
    await settle();
    expect(document.activeElement === tabButton('files')).toBe(true);
    press(tabButton('files'), 'Escape');
    await settle();
    await choose(SESSION_ID);
    expect(state()).toEqual(['open', 'files', 'false']);
    await choose(SESSION_ID_2);
    expect(state()).toEqual(['closed', 'files', 'false']);
  });

  it.each(['browser', 'inspector'] as const)('never brings a %s back from another chat', async (tab) => {
    writeWorkspaceDockTab('browser');
    await mount(true);
    expect(state()).toEqual(['closed', '', 'false']);
    await activate('.dock-toggle');
    await activate('#dock-tab-' + tab);
    expect(state()[1]).toBe(tab);
    await choose(SESSION_ID_2);
    await choose(SESSION_ID);
    expect(state()).toEqual(['closed', 'files', 'false']);
    expect(readChatDocks()).toEqual([{ workspace, session: SESSION_ID, tab: 'files', open: false }]);
    expect(readWorkspaceDockTab()).toBe('browser');
  });

  it('isolates workers and projects even if a chat id repeats', async () => {
    writeChatDocks([
      { workspace, session: SESSION_ID, tab: 'review', open: true },
      { workspace: '/another', session: CHILD_SESSION_ID, tab: 'files', open: true },
    ]);
    await mount(true, CHILD_SESSION_ID);
    expect(state()).toEqual(['closed', '', 'false']);
    expect(reviewChanges).not.toHaveBeenCalled();
    expect(listWorkspaceTree).not.toHaveBeenCalled();
  });

  it('ignores a stale Review response after restoring a different session', async () => {
    let finish!: (review: SessionReview) => void;
    vi.mocked(reviewChanges).mockReturnValueOnce(new Promise((done) => { finish = done; }));
    writeChatDocks(roots.map(({ id }) => ({ workspace, session: id, tab: 'review', open: true })));
    await mount(true);
    await choose(SESSION_ID_2);
    expect(element('.review-diff-path').textContent).toContain('src/second.ts');
    await act(async () => finish(REVIEW));
    expect(element('.review-diff-path').textContent).toContain('src/second.ts');
    expect(container.textContent).not.toContain('src/app.tsx');
  });

  it.each([true, false])('adopts a draft only after matching native creation (confirmed %s)', async (confirmed) => {
    await mount(true, null, confirmed ? workspace : '/other');
    // An unsent thread has no session header. Open Files via its shell shortcut.
    expect(element('.new-thread-stage')).not.toBeNull();
    await shortcut('\\', 'Backslash');
    expect(state()).toEqual(['open', 'files', 'false']);
    expect(readChatDocks()).toEqual([]);
    const input = element('.composer-input');
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(input, 'Start a chat');
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await act(async () => { input.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'Enter', bubbles: true, cancelable: true,
    })); });
    expect(native.invoke).toHaveBeenCalledWith('send_prompt', { prompt: 'Start a chat', displayTarget: { kind: 'draft', workspace } });
    expect(readChatDocks()).toEqual(confirmed ? [{ workspace, session: fresh, tab: 'files', open: true }] : []);
  });

  it('finds the opt-in through settings search and clears per-chat storage on opt-out', async () => {
    expect(paletteSettings('shared side panel')[0]?.label).toBe('Remember panels per chat');
    writeChatDocks([{ workspace, session: SESSION_ID, tab: 'files', open: true }]);
    await mount(true);
    await shortcut('o', 'KeyO');
    const input = element('.palette-search-input');
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, 'shared side panel');
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await activate('.palette-setting-row[aria-label="Remember panels per chat"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    const setting = '[role="switch"][aria-label="Remember panels per chat"]';
    expect(element(setting).getAttribute('aria-checked')).toBe('true');
    await activate(setting);
    expect(element(setting).getAttribute('aria-checked')).toBe('false');
    expect(readChatDocks()).toEqual([]);
  });
});

describe('WorkspaceDock — first layout and inherited width', () => {
  const reads = vi.fn(() => new DOMRect(0, 0, 1125, 800));
  const deliveries: Array<() => void> = [];
  const hostWidth = () => container.style.getPropertyValue('--workspace-dock-width');
  const render = (open: boolean, expanded = false) => act(() => {
    root.render(createElement(WorkspaceDock, {
      open, tab: 'review', expanded, onSplitChange: vi.fn(), onTabChange: vi.fn(),
      onClose: vi.fn(), children: null,
    }));
  });

  beforeEach(() => {
    container.className = 'app-window-frame workspace-body';
    container.getBoundingClientRect = reads;
    Object.defineProperty(container, 'currentCSSZoom', { value: 1.25, configurable: true });
    writeWorkspaceDockWidth(700);
    deliveries.length = 0;
    vi.stubGlobal('ResizeObserver', class {
      constructor(receive: () => void) { deliveries.push(receive); }
      observe() {}
      disconnect() {}
    });
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    reads.mockReset();
  });

  it('lets the first closed observer measure without restyling messages, then opens at the measured zoom', () => {
    render(false);
    expect(reads).not.toHaveBeenCalled();
    expect(hostWidth()).toBe('');
    expect(deliveries).toHaveLength(1);
    Object.defineProperty(container.querySelector('.workspace-dock-body')!, 'clientHeight', { value: 650 });
    act(() => deliveries[0]!());
    expect(reads).toHaveBeenCalledTimes(1);
    expect(separator().getAttribute('aria-valuemax')).toBe('580');
    expect(hostWidth()).toBe('');
    render(true);
    expect(hostWidth()).toBe('580px');
    expect(container.querySelector('.dock-split-toggle')).not.toBeNull();
    expect(localStorage.getItem('truongcode.ui.workspaceDockWidth.v1')).toBe('700');
    press(separator(), 'ArrowRight');
    expect(hostWidth()).toBe('556px');
    render(false);
    expect(hostWidth()).toBe('556px');
    expect(dockEl().hasAttribute('inert')).toBe(true);
    act(() => root.render(null));
    expect(hostWidth()).toBe('');
    reads.mockClear();
    act(() => deliveries.forEach(deliver => deliver()));
    expect(reads).not.toHaveBeenCalled();
  });

  it('measures a cold open before any observer callback and ignores the retired callback', () => {
    render(false);
    const closed = deliveries[0]!;
    render(true);
    expect(reads).toHaveBeenCalledTimes(1);
    expect(hostWidth()).toBe('580px');
    act(() => closed());
    expect(reads).toHaveBeenCalledTimes(1);
    render(true, true);
    expect(dockEl().dataset.dockExpanded).toBe('true');
    expect(hostWidth()).toBe('580px');
    render(true);
    expect(hostWidth()).toBe('580px');
  });

  it('measures a restored open panel immediately and follows zoom and resize while hidden', () => {
    render(true);
    expect(hostWidth()).toBe('580px');
    render(false);
    Object.defineProperty(container, 'currentCSSZoom', { value: 1 });
    act(() => { window.dispatchEvent(new Event('resize')); });
    expect(hostWidth()).toBe('700px');
    render(true);
    expect(separator().getAttribute('aria-valuenow')).toBe('700');
    expect(hostWidth()).toBe('700px');
  });

  it('falls back to immediate measurement and window resize when observers are unavailable', () => {
    vi.stubGlobal('ResizeObserver', undefined);
    render(false);
    expect(reads).toHaveBeenCalledTimes(1);
    expect(separator().getAttribute('aria-valuenow')).toBe('580');
    expect(hostWidth()).toBe('');
    Object.defineProperty(window, 'innerWidth', { configurable: true, value: 1200 });
    act(() => { window.dispatchEvent(new Event('resize')); });
    expect(separator().getAttribute('aria-valuenow')).toBe('480');
    render(true);
    expect(hostWidth()).toBe('480px');
    expect(localStorage.getItem('truongcode.ui.workspaceDockWidth.v1')).toBe('700');
  });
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

  it('lets a later user focus or tab change supersede the pending focus-on-open timer', async () => {
    await renderHarness({ open: false, tab: null, expanded: false });
    click(container.querySelector('#harness-trigger-review') as HTMLElement);
    const composer = container.querySelector<HTMLElement>('#harness-composer')!;
    composer.focus();
    await flushTimer();
    expect(document.activeElement).toBe(composer);
    click(container.querySelector('[data-dock-close]') as HTMLElement);
    click(container.querySelector('#harness-trigger-review') as HTMLElement);
    tabButton('review').focus();
    press(tabButton('review'), 'ArrowRight');
    await flushTimer();
    expect(document.activeElement).toBe(tabButton('browser'));
    expect(observed.dock.tab).toBe('browser');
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
  it('uses the measured column, preserves user width and cancels an interrupted drag', async () => {
    const key = 'truongcode.ui.workspaceDockWidth.v1';
    localStorage.setItem(key, '700');
    container.className = 'app-window-frame';
    Object.defineProperty(container, 'currentCSSZoom', { value: 1.2 });
    await renderHarness({ open: true, tab: 'files', expanded: false });
    const sep = separator();
    let pixels = 900;
    vi.spyOn(host(), 'getBoundingClientRect').mockImplementation(() => new DOMRect(0, 0, pixels, 660));
    const resize = () => act(() => { window.dispatchEvent(new Event('resize')); });
    resize();
    expect(sep.getAttribute('aria-valuemax')).toBe('430');
    expect(sep.getAttribute('aria-valuenow')).toBe('430');
    press(sep, 'End');
    pointer(sep, 'pointerdown', { clientX: 1000 });
    pointer(window, 'pointerup');
    expect(localStorage.getItem(key)).toBe('700');
    pointer(sep, 'pointerdown', { clientX: 1000 });
    pointer(window, 'pointermove', { clientX: 1060 });
    expect(sep.getAttribute('aria-valuenow')).toBe('380');
    pointer(window, 'pointercancel');
    expect(sep.getAttribute('aria-valuenow')).toBe('430');
    expect(localStorage.getItem(key)).toBe('700');
    pointer(sep, 'pointerdown', { clientX: 1000 });
    pointer(window, 'pointermove', { clientX: 1060 });
    pixels = 1300;
    resize();
    pointer(window, 'pointerup');
    expect(host().classList.contains('is-dock-resizing')).toBe(false);
    expect(sep.getAttribute('aria-valuemax')).toBe('720');
    expect(sep.getAttribute('aria-valuenow')).toBe('700');
    expect(localStorage.getItem(key)).toBe('700');
  });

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

  it('keeps a live resize across a panel rerender and releases the host width and gesture on unmount', async () => {
    const initial = { open: true, tab: 'files' as const, expanded: false };
    await renderHarness(initial);
    const oldHost = host();
    const handle = separator();
    pointer(handle, 'pointerdown', { clientX: 1000 });
    pointer(window, 'pointermove', { clientX: 920 });
    await renderHarness(initial);
    expect(separator()).toBe(handle);
    expect(oldHost.classList.contains('is-dock-resizing')).toBe(true);
    pointer(window, 'pointermove', { clientX: 900 });
    expect(oldHost.style.getPropertyValue('--workspace-dock-width')).toBe('620px');
    act(() => root.render(null));
    expect(oldHost.classList.contains('is-dock-resizing')).toBe(false);
    expect(oldHost.style.getPropertyValue('--workspace-dock-width')).toBe('');
    pointer(window, 'pointerup');
    expect(localStorage.getItem('truongcode.ui.workspaceDockWidth.v1')).toBeNull();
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
