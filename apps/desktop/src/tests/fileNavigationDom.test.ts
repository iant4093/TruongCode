// @vitest-environment jsdom
import { act, createElement, useLayoutEffect } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, onTestFinished, vi } from 'vitest';
import { App } from '../App';
import { createTranscriptScanner } from '../lib/findDom';
import { SOURCE_GROUP_SIZE, SOURCE_RUN_SIZE, sourceRow, sourceRunRange, sourceRuns } from '../lib/sourceRanges';
import { sourceTextSelection } from '../lib/sourceSelection';
import { readSourceRecord } from '../lib/sourceComments';
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import { resolveQuoteSelection } from '../lib/messageQuotesDom';
import * as workspaceWatch from '../lib/workspaceWatch';
import { ToolTimeline } from '../components/ToolTimeline';
import type { ToolStepView } from '../lib/ledger';
import { FILE_TABS_KEY, loadFileTabs, type FileTabs } from '../lib/fileTabs';
import { REVIEW_LAYOUT_KEY } from '../lib/reviewLayout';
import { readWorkspaceDockTab, writeWorkspaceDockTab } from '../lib/workspaceDock';
import { PREFS_STORAGE_KEY, loadPreferences } from '../lib/preferences';
import { EXTERNAL_EDITOR_KEY } from '../lib/editorPreference';
import type { AgentEvent, PendingSecretRequest, SessionReview, WorkspaceFileContent, WorkspaceSnapshot } from '../contract';
import type { WorkspaceFilesChangedEvent } from '../contract';
import type { TerminalLeaderConfig } from '../lib/terminalLeader';
import type { TerminalPanelProps } from '../components/TerminalPanel';
import {
  SESSION_ID, SESSION_ID_2, assistantMessage, session, snapshot, textPart, toolCallPart,
  toolMessage, toolResultPart, userMessage,
} from './fixtures';

const bridge = vi.hoisted(() => ({
  invoke: vi.fn(), read: vi.fn(), external: vi.fn(),
  leader: undefined as TerminalLeaderConfig | undefined,
  web: undefined as TerminalPanelProps['onOpenWebLink'],
  secret: null as null | ((event: { payload: PendingSecretRequest }) => void),
  agent: null as null | ((event: { payload: AgentEvent }) => void),
  watch: null as null | ((event: { payload: WorkspaceFilesChangedEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: bridge.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('../components/TerminalPanel', () => ({
  TerminalPanel: ({ leader, onConnected, onOpenWebLink }: TerminalPanelProps) => {
    useLayoutEffect(() => { onConnected?.(); }, [onConnected]);
    bridge.leader = leader;
    bridge.web = onOpenWebLink;
    return null;
  },
}));
vi.mock('../lib/tauri', async (importOriginal) => ({
  ...await importOriginal<typeof import('../lib/tauri')>(), openExternalUrl: bridge.external,
}));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof bridge.agent | typeof bridge.secret | typeof bridge.watch) => {
    if (name === 'agent-event') bridge.agent = receive as typeof bridge.agent;
    if (name === 'workspace-files-changed') bridge.watch = receive as typeof bridge.watch;
    if (name === 'secret-requested') bridge.secret = receive as typeof bridge.secret;
    return () => {};
  },
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const originalScroll = Element.prototype.scrollIntoView;
let displayed: WorkspaceSnapshot;
let review: SessionReview;
let pendingReview: Promise<SessionReview> | null;
let root: Root;
let container: HTMLDivElement;

function source(path: string): WorkspaceFileContent {
  return { path, name: path.split('/').at(-1)!, dir: 'src', extension: 'rs', language: 'Rust',
    size: 14, mtime_ms: 12, binary: false, truncated: false, content: 'one\ntwo\nthree\n' };
}

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal('matchMedia', () => ({
    matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn(),
  }));
  vi.stubGlobal('open', vi.fn());
  Element.prototype.scrollIntoView = vi.fn();
  bridge.agent = null;
  bridge.watch = null;
  bridge.secret = null;
  bridge.leader = undefined;
  bridge.web = undefined;
  bridge.external.mockReset().mockResolvedValue(undefined);
  bridge.read.mockReset().mockImplementation(async (path: string) => source(path));
  pendingReview = null;
  review = {
    session_id: SESSION_ID, baseline: { snapshot_id: 'before', created_at: 1, snapshots: 1 },
    files: [{ path: 'src/a.rs', status: 'modified', additions: 1, deletions: 1,
      diff: '--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,2 +1,2 @@\n one\n-old\n+two\n',
      truncated: false, binary: false }],
    totals: { files: 1, additions: 1, deletions: 1, truncated: false },
  };
  bridge.invoke.mockReset().mockImplementation(async (name: string, args: { path: string }) => {
    switch (name) {
      case 'bootstrap': return displayed;
      case 'read_workspace_file': return bridge.read(args.path);
      case 'browser_tabs_open': return { tabs: [{ id: '1' }], active_tab_id: '1', page_open: true };
      case 'workspace_file_stat': return { mtime_ms: 12, size: 14 };
      case 'review_changes': return pendingReview ?? review;
      case 'get_home_overview': return { workspace_path: displayed.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native request ' + name);
    }
  });
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = originalScroll;
  localStorage.clear();
  vi.unstubAllGlobals();
});

async function mount(text: string, tools = false, workspace = '/work/demo') {
  displayed = snapshot({ workspace_path: workspace, messages: [
    userMessage('user', 'Find it'),
    ...(tools ? [
      assistantMessage('request', [toolCallPart('call', 'read', { path: 'src\\sample.rs', offset: 3 })]),
      toolMessage('result', [toolResultPart('call', 'read', '3: three')]),
    ] : []),
    assistantMessage('reply', [textPart(text)]),
  ] });
  await act(async () => root.render(createElement(App)));
}

const link = '.md-body .md-reply-link';
async function activate(selector: string, type = 'click', options: MouseEventInit = {}) {
  const target = container.querySelector<HTMLElement>(selector);
  expect(target, selector).not.toBeNull();
  const event = new MouseEvent(type, { bubbles: true, cancelable: true, ...options });
  await act(async () => { target!.dispatchEvent(event); });
  if (container.querySelector('.file-viewer-layer .deferred-panel-status')) {
    await act(async () => { await vi.dynamicImportSettled(); });
  }
  return event;
}

async function pickerKey(key: string, init: KeyboardEventInit = {}) {
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', {
      key, ctrlKey: true, bubbles: true, cancelable: true, ...init,
    }));
  });
  await act(async () => { await vi.dynamicImportSettled(); });
}

const snapshotTicket = 'eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee';
const dockedSource = '[data-source-snapshot]';
const snapPath = 'src/lines.rs';
async function displaySnapshot(pin = true) {
  bridge.read.mockImplementation(async (path: string) => ({
    ...source(path), copy_ticket: snapshotTicket, outline_ticket: snapshotTicket,
  }));
  await mount('[Source](src/lines.rs#L2)');
  await activate(link);
  if (pin) {
    await activate('.file-keep-source');
    await act(async () => { await vi.dynamicImportSettled(); });
    expect(container.querySelector(dockedSource)).toBeTruthy();
  }
}

async function changeSource(path: string, workspace = '/work/demo') {
  await act(async () => bridge.watch!({ payload: {
    workspace, paths: [{ path, kind: 'changed' }], seq: 1, count: 1, truncated: false,
  } }));
}

async function withSourceSearch(assertions: () => Promise<void>, measure?: (range: Range) => void) {
  const original = Object.getOwnPropertyDescriptor(Range.prototype, 'getBoundingClientRect');
  Object.defineProperty(Range.prototype, 'getBoundingClientRect', {
    configurable: true, value(this: Range) {
      measure?.(this);
      return new DOMRect(0, 0, 10, 10);
    },
  });
  try { await assertions(); } finally {
    if (original) Object.defineProperty(Range.prototype, 'getBoundingClientRect', original);
    else Reflect.deleteProperty(Range.prototype, 'getBoundingClientRect');
  }
}

const snapshotField = () => container.querySelector<HTMLInputElement>('.source-snapshot .find-input')!;
const snapshotStatus = () => container.querySelector('.source-snapshot .find-status')?.textContent;
async function localKey(target: HTMLElement, key: string, init: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
  await act(async () => { target.dispatchEvent(event); });
  return event.defaultPrevented;
}
async function localInput(field: HTMLInputElement, text: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, text);
    field.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

const otherSource = 'src/树 café.rs';
const dockCell = (path: string) => '[data-tree-path="' + path + '"]';
const eye = (path: string) => dockCell(path) + ' [data-files-preview]';
const tabLabel = (i: number) => '.dock-file-tab:nth-child(' + i + ') .dock-file-label';
const readCalls = () => bridge.invoke.mock.calls.filter(([name]) => /read_workspace|workspace_file|list_workspace_tree|send_prompt/.test(name));

function treeListing(paths: string[], truncated = false) {
  return {
    files: paths.map(path => ({
      name: path.slice(path.lastIndexOf('/') + 1), dir: path.split('/').slice(0, -1).join('/'), path,
    })),
    limit: 2000, truncated,
  };
}

async function openReplyFolder(result: () => Promise<ReturnType<typeof treeListing>>) {
  const original = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation(async (cmd: string, args: unknown) =>
    cmd === 'list_workspace_tree' ? result() : original(cmd, args));
  await mount('See `src/views/` and [labels](lib/%E5%90%8D%E5%89%8D/).');
  const code = container.querySelector<HTMLElement>('code[data-reply-folder]')!;
  const label = container.querySelector<HTMLElement>('button[data-reply-folder]')!;
  expect(code.title).toBe('Show folder in Files · src/views/');
  expect(label.title).toBe('Show folder in Files · lib/名前/');
  for (const element of [code, label, container.querySelector<HTMLElement>('.workbench-scroll')!]) {
    element.getBoundingClientRect = () => new DOMRect(0, 0, 240, 32);
  }
  await act(async () => code.focus());
  expect(readCalls()).toEqual([]);
  return { code, label };
}

const folderReceipt = {
  folder: 'src/views', entries: [{ name: 'panel.ts', directory: false }], next: null, selected: null,
};

function folderPageFixture(page: () => Promise<unknown>) {
  const original = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation(async (command: string, args: unknown) => {
    if (command === 'list_workspace_directory') return page();
    if (command === 'cancel_workspace_file_search') return;
    return original(command, args);
  });
}

it.each(['omitted', 'empty'])('uses an exact page for an %s reply folder and reads no child', async kind => {
  const empty = kind === 'empty';
  folderPageFixture(async () => empty ? { ...folderReceipt, entries: [] } : folderReceipt);
  const { code } = await openReplyFolder(async () => ({
    ...treeListing(empty ? [] : ['src/other.rs', 'lib/source.rs'], !empty), git_ticket: snapshotTicket,
  }));
  expect(await localKey(code, 'Enter')).toBe(true);
  await act(async () => { await vi.dynamicImportSettled(); });
  const folder = container.querySelector(dockCell('src/views'));
  expect(folder?.getAttribute('aria-expanded')).toBe('true');
  expect(document.activeElement).toBe(folder);
  expect(!!container.querySelector(dockCell('src/views/panel.ts'))).toBe(!empty);
  if (empty) {
    expect(container.querySelector('[data-files-truncated]')).toBeNull();
    expect(container.querySelector('.files-notice')?.textContent).toContain('No visible entries in this folder.');
  }
  expect(directoryCalls()).toHaveLength(1);
  expect(directoryCalls()[0]).toMatchObject({
    expectedWorkspace: '/work/demo', listingTicket: snapshotTicket,
    directory: { folder: 'src/views', focus: null, after: null },
  });
  expect(readCalls().map(([cmd]) => cmd)).toEqual(['list_workspace_tree']);
  expect(loadFileTabs()).toEqual([]);
});

it.each(['filter', 'keyboard', 'watcher', 'permission'])('retires a reply folder page on %s before rendering', async reason => {
  let finish!: (page: typeof folderReceipt) => void;
  folderPageFixture(() => new Promise(resolve => { finish = resolve; }));
  const { code } = await openReplyFolder(async () => ({ ...treeListing(['src/other.rs'], true), git_ticket: snapshotTicket }));
  await act(async () => code.click());
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(directoryCalls()).toHaveLength(1);
  expect(container.querySelector('[data-files-tree]')?.getAttribute('aria-busy')).toBe('true');
  if (reason === 'filter') {
    const filter = container.querySelector<HTMLInputElement>('.files-filter input')!;
    await act(async () => filter.focus());
    await localInput(filter, 'views');
  }
  if (reason === 'keyboard') await localKey(document.activeElement as HTMLElement, 'ArrowDown');
  if (reason === 'watcher') await changeSource('src/other.rs');
  if (reason === 'permission') {
    await act(async () => bridge.agent?.({ payload: { type: 'permission_requested', request: {
      id: 'visible', action: 'read', target: 'src/other.rs', session_id: SESSION_ID,
    } } }));
  }
  expect(bridge.invoke).toHaveBeenCalledWith('cancel_workspace_file_search', { request: directoryCalls()[0].request });
  const focused = document.activeElement;
  await act(async () => finish(folderReceipt));
  expect(document.activeElement).toBe(focused);
  expect(container.querySelector(dockCell('src/views'))).toBeNull();
  expect(container.querySelector(dockCell('src'))?.getAttribute('aria-expanded')).toBe('false');
  expect(bridge.read).not.toHaveBeenCalled();
});

it('opens nested reply folders from fresh listings, preserving unrelated branches and never reading a child', async () => {
  const { code, label } = await openReplyFolder(async () => treeListing(['src/views/index.ts', 'lib/名前/ui.ts']));
  expect(await localKey(code, 'Enter', { repeat: true })).toBe(false);
  await activate('code[data-reply-folder]', 'click', { ctrlKey: true });
  expect(readCalls()).toEqual([]);
  expect(await localKey(code, 'Enter')).toBe(true);
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(document.activeElement).toBe(container.querySelector(dockCell('src/views')));
  expect(container.querySelector(dockCell('src/views/index.ts'))).not.toBeNull();
  await act(async () => label.click());
  expect(document.activeElement).toBe(container.querySelector(dockCell('lib/名前')));
  expect(container.querySelector(dockCell('src/views/index.ts'))).not.toBeNull();
  expect(container.querySelector(dockCell('lib/名前/ui.ts'))).not.toBeNull();
  expect(readCalls().map(([name]) => name)).toEqual(['list_workspace_tree', 'list_workspace_tree']);
  expect(loadFileTabs()).toEqual([]);
});

it('yields to a new Files filter and ignores later clicks while that user query is present', async () => {
  let finish!: (rows: ReturnType<typeof treeListing>) => void;
  const { code, label } = await openReplyFolder(() => new Promise(resolve => { finish = resolve; }));
  await act(async () => code.click());
  await act(async () => { await vi.dynamicImportSettled(); });
  const filter = container.querySelector<HTMLInputElement>('.files-filter input')!;
  await act(async () => filter.focus());
  await localInput(filter, 'mine');
  await act(async () => finish(treeListing(['src/views/index.ts', 'lib/名前/ui.ts'])));
  expect(document.activeElement).toBe(filter);
  expect(container.querySelector(dockCell('src/views'))).toBeNull();
  await act(async () => label.click());
  expect(readCalls().filter(([name]) => name === 'list_workspace_tree')).toHaveLength(1);
  expect(filter.value).toBe('mine');
  expect(bridge.read).not.toHaveBeenCalled();
});

it.each(['src/views2/file.ts', 'src/views/.env'])('does not infer folder ownership from %s', async entry => {
  const { code } = await openReplyFolder(async () => treeListing([entry], true));
  const original = code.dataset.replyFolder;
  code.dataset.replyFolder = 'src/views2';
  await act(async () => code.click());
  expect(readCalls()).toEqual([]);
  code.dataset.replyFolder = original;
  await act(async () => code.click());
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(document.activeElement?.id).toBe('dock-tab-files');
  expect(container.querySelector(dockCell('src'))?.getAttribute('aria-expanded')).toBe('false');
  expect(readCalls().map(([name]) => name)).toEqual(['list_workspace_tree']);
});

async function openDockFiles(saved: string[] = [], entries = [snapPath, otherSource, 'src/pic.png']) {
  if (saved.length) localStorage.setItem(FILE_TABS_KEY, JSON.stringify([{
    workspace: '/work/demo', root: SESSION_ID, paths: saved, active: saved[0], closed: [],
  }]));
  const original = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation(async (cmd: string, args: unknown) => {
    if (cmd === 'list_workspace_tree') return treeListing(entries);
    return original(cmd, args);
  });
  bridge.read.mockImplementation(async (path: string) => ({ ...source(path), copy_ticket: snapshotTicket }));
  await mount('Files');
  await activate('.dock-trigger[aria-label="Open Files tab"]');
  await act(async () => { await vi.dynamicImportSettled(); });
  await activate(dockCell('src'));
  expect(readCalls().map(([name]) => name)).toEqual(['list_workspace_tree']);
}

async function dockClick(selector: string) {
  await activate(selector);
  await act(async () => { await vi.dynamicImportSettled(); });
}

function returnListing(answer: () => Promise<ReturnType<typeof treeListing>>) {
  const original = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation((cmd: string, args: unknown) => cmd === 'list_workspace_tree' ? answer() : original(cmd, args));
}

it('tree return follows the currently displayed source without restoring old files, Git or a content cache', async () => {
  await openDockFiles([otherSource], [snapPath, otherSource, 'docs/README.md', 'lib/old.ts']);
  await activate(dockCell('docs'));
  await activate(dockCell('lib'));
  await dockClick(eye(snapPath));
  await dockClick(tabLabel(1));
  returnListing(async () => treeListing([otherSource, 'docs/new.md', 'lib2/index.ts'], true));
  await dockClick('.source-snapshot [aria-label="Show file tree"]');
  expect(container.querySelector(dockCell('src'))?.getAttribute('aria-expanded')).toBe('true');
  expect(container.querySelector(dockCell('docs'))?.getAttribute('aria-expanded')).toBe('true');
  expect(container.querySelector(dockCell('docs/new.md'))).not.toBeNull();
  expect(container.querySelector(dockCell('docs/README.md'))).toBeNull();
  expect(container.querySelector(dockCell('lib'))).toBeNull();
  expect(container.querySelector(dockCell('lib2'))?.getAttribute('aria-expanded')).toBe('false');
  expect(container.querySelector('[data-files-truncated]')).not.toBeNull();
  expect(container.querySelector(dockCell(otherSource))?.getAttribute('tabindex')).toBe('0');
  expect(document.activeElement?.id).toBe('dock-tab-files');
  expect(JSON.stringify(localStorage)).not.toContain(snapPath);
  expect(JSON.stringify(localStorage)).not.toContain('docs');
  expect(bridge.invoke.mock.calls.filter(([cmd]) => cmd === 'list_workspace_tree').map(([, args]) => args)).toEqual([
    { limit: 2000, expectedWorkspace: '/work/demo', statusTicket: undefined },
    { limit: 2000, expectedWorkspace: '/work/demo', statusTicket: undefined },
  ]);
  expect(readCalls().map(([name]) => name)).toEqual([
    'list_workspace_tree', 'read_workspace_file', 'read_workspace_file', 'list_workspace_tree',
  ]);
});

it('tree return reveals a current modal handoff only after deliberately requesting Files', async () => {
  await displaySnapshot();
  expect(readCalls().filter(([cmd]) => cmd === 'list_workspace_tree')).toHaveLength(0);
  returnListing(async () => treeListing([otherSource, snapPath]));
  await dockClick('.source-snapshot [aria-label="Show file tree"]');
  expect(container.querySelector(dockCell(snapPath))?.getAttribute('tabindex')).toBe('0');
  expect(bridge.read).toHaveBeenCalledTimes(1);
});

const backToTree = '.source-snapshot [aria-label="Show file tree"]';
const refreshTicket = 'cccccccc-cccc-4ccc-8ccc-cccccccccccc';

async function openNativePreview(result: () => Promise<unknown>) {
  const original = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation(async (cmd: string, args: unknown) => {
    if (cmd === 'list_workspace_tree') return {
      ...treeListing([snapPath, 'docs/old.md', 'lib/missing.ts']), git_ticket: snapshotTicket,
    };
    if (cmd === 'list_workspace_directory') return result();
    if (cmd === 'cancel_workspace_file_search') return;
    return original(cmd, args);
  });
  bridge.read.mockImplementation(async (path: string) => ({ ...source(path), copy_ticket: snapshotTicket }));
  await mount('Source');
  await dockClick('.dock-trigger[aria-label="Open Files tab"]');
  for (const path of ['docs', 'lib', 'src']) await activate(dockCell(path));
  await dockClick(eye(snapPath));
  const back = container.querySelector<HTMLButtonElement>(backToTree)!;
  await act(async () => back.focus());
  expect(directoryCalls()).toEqual([]);
  return back;
}

it.each(['viewer', 'tree'])('returns to an omitted %s source only after a fresh page, preserving verified branches', async origin => {
  const firstPage = () => Promise.resolve({ ...branchPage, selected: 'lines.rs' });
  if (origin === 'viewer') {
    folderPageFixture(firstPage);
    await displaySnapshot();
  } else await openNativePreview(firstPage);
  const before = loadFileTabs();
  returnListing(async () => ({
    ...treeListing(['docs/new.md', 'lib2/replaced.ts'], true), git_ticket: refreshTicket,
  }));
  await dockClick(backToTree);
  expect(directoryCalls()).toHaveLength(1);
  expect(directoryCalls()[0]).toMatchObject({
    listingTicket: refreshTicket, expectedWorkspace: '/work/demo',
    directory: { folder: 'src', after: null, focus: 'lines.rs' },
  });
  expect(container.querySelector(dockCell(snapPath))?.getAttribute('tabindex')).toBe('0');
  expect(document.activeElement?.id).toBe('dock-tab-files');
  expect(container.querySelector(dockCell('docs'))?.getAttribute('aria-expanded')).toBe(String(origin === 'tree'));
  expect(container.querySelector(dockCell('docs/old.md'))).toBeNull();
  expect(container.querySelector(dockCell('lib'))).toBeNull();
  expect(container.querySelector(dockCell('lib2'))?.getAttribute('aria-expanded')).toBe('false');
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(snapPath);
  expect(loadFileTabs()).toEqual(before);
  expect(readCalls().filter(([cmd]) => cmd === 'list_workspace_tree')).toHaveLength(origin === 'tree' ? 2 : 1);
  expect(JSON.stringify(localStorage)).not.toContain(refreshTicket);
});

it.each(['missing parent', 'removed', 'no ticket', 'wrong folder', 'wrong source', 'listing failure'])(
  'keeps a docked preview and its focus on a %s return, then verifies again on retry', async reason => {
    const back = await openNativePreview(async () => {
      if (reason === 'missing parent') throw new Error('private folder detail');
      return { ...branchPage, folder: reason === 'wrong folder' ? 'other' : 'src',
        selected: reason === 'wrong source' ? 'different.rs' : 'lines.rs' };
    });
    returnListing(async () => {
      if (reason === 'listing failure') throw new Error('private folder detail');
      return { ...treeListing(['docs/new.md'], reason !== 'removed'), git_ticket: reason === 'no ticket' ? '' : refreshTicket };
    });
    const before = loadFileTabs();
    const view = container.querySelector<HTMLElement>('.source-snapshot .file-viewer-code-wrap')!;
    view.scrollTop = 112;
    await dockClick(backToTree);
    expect(container.querySelector('.source-snapshot .file-viewer-code-wrap')).toBe(view);
    expect(view.scrollTop).toBe(112);
    expect(container.querySelector('[data-files-tree]')).toBeNull();
    expect(document.activeElement).toBe(back);
    expect(container.textContent).not.toContain('private folder detail');
    expect(directoryCalls()).toHaveLength(['missing parent', 'wrong folder', 'wrong source'].includes(reason) ? 1 : 0);
    expect(loadFileTabs()).toEqual(before);
    returnListing(async () => treeListing([snapPath]));
    await dockClick(backToTree);
    expect(container.querySelector(dockCell(snapPath))?.getAttribute('tabindex')).toBe('0');
    expect(bridge.read).toHaveBeenCalledExactlyOnceWith(snapPath);
  },
);

it('can deliberately browse after a missing parent without closing the saved tab or retrying the old path', async () => {
  await openNativePreview(async () => { throw new Error('folder was removed'); });
  await activate('.dock-file-keep');
  const saved = loadFileTabs();
  expect(saved[0]?.paths).toContain(snapPath);
  returnListing(async () => ({ ...treeListing(['docs/README.md'], true), git_ticket: refreshTicket }));
  await dockClick(backToTree);
  const fallback = '[aria-label="Browse files without locating the preview"]';
  expect(container.querySelector(backToTree)).not.toBeNull();
  expect(container.querySelector(dockCell('docs'))).toBeNull();
  await act(async () => container.querySelector<HTMLElement>(fallback)!.focus());
  await dockClick(fallback);
  expect(container.querySelector(backToTree)).toBeNull();
  expect(container.querySelector(dockCell('docs'))?.getAttribute('aria-expanded')).toBe('false');
  expect(container.querySelector(dockCell('src'))).toBeNull();
  expect(document.activeElement?.id).toBe('dock-tab-files');
  expect(directoryCalls()).toHaveLength(1);
  expect(loadFileTabs()).toEqual(saved);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(snapPath);
});

it.each(['keyboard', 'focus', 'watcher'])('ignores a superseded snapshot return after %s activity', async reason => {
  let finish!: (page: unknown) => void;
  const back = await openNativePreview(() => new Promise(resolve => { finish = resolve; }));
  returnListing(async () => ({ ...treeListing(['README.md'], true), git_ticket: refreshTicket }));
  await dockClick(backToTree);
  expect(directoryCalls()).toHaveLength(1);
  if (reason === 'watcher') await changeSource('docs/changed.md');
  if (reason === 'keyboard') await localKey(back, 'ArrowDown');
  if (reason === 'focus') await act(async () => container.querySelector<HTMLTextAreaElement>('.composer-input')!.focus());
  expect(bridge.invoke).toHaveBeenCalledWith('cancel_workspace_file_search', { request: directoryCalls()[0].request });
  const focused = document.activeElement;
  await act(async () => finish({ ...branchPage, selected: 'lines.rs' }));
  expect(document.activeElement).toBe(focused);
  expect(container.querySelector(backToTree)).toBe(back);
  expect(container.querySelector('[data-files-tree]')).toBeNull();
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(snapPath);
});

it.each(['truncated', 'renamed', 'mismatch', 'watch', 'hidden', 'refresh', 'permission'] as const)(
  'tree return drops stale state on %s before a delayed listing and never retries it', async reason => {
    await openDockFiles();
    await dockClick(eye(snapPath));
    let finish!: (answer: ReturnType<typeof treeListing>) => void;
    let calls = 0;
    returnListing(async () => ++calls === 1 ? new Promise(resolve => { finish = resolve; }) :
      treeListing([snapPath, otherSource]));
    await dockClick('.source-snapshot [aria-label="Show file tree"]');
    expect(container.querySelector(dockCell('src'))).toBeNull();
    if (reason === 'watch') await changeSource(snapPath);
    if (reason === 'hidden') {
      const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
      try { await act(async () => { document.dispatchEvent(new Event('visibilitychange')); }); }
      finally { hidden.mockRestore(); }
    }
    if (reason === 'refresh') await activate('[aria-label="Refresh files"]');
    if (reason === 'permission') {
      await act(async () => bridge.agent!({ payload: { type: 'permission_requested', request: {
        id: 'read', action: 'read', session_id: SESSION_ID, target: '/work/demo/private', description: 'Incoming read.',
      } } }));
      expect(container.querySelector('.permission-dialog')).not.toBeNull();
    }
    const listing = treeListing(reason === 'truncated' || reason === 'renamed' ? [otherSource] : [snapPath, otherSource],
      reason === 'truncated');
    if (reason === 'mismatch') listing.files[0]!.dir = 'elsewhere';
    await act(async () => { finish(listing); });
    expect(container.querySelector(dockCell('src'))?.getAttribute('aria-expanded')).toBe('false');
    expect(container.querySelector(dockCell(snapPath))).toBeNull();
    if (reason !== 'permission') {
      await activate('[aria-label="Refresh files"]');
      expect(container.querySelector(dockCell('src'))?.getAttribute('aria-expanded')).toBe('false');
    }
    expect(bridge.read).toHaveBeenCalledTimes(1);
    expect(loadFileTabs()).toEqual([]);
  });

it.each(['Enter', ' ', 'preview', 'actions'])('reveals a clipped Files row before %s without activating it', async action => {
  await openDockFiles();
  const view = container.querySelector<HTMLElement>('[data-files-tree]')!;
  const row = container.querySelector<HTMLElement>(dockCell(snapPath))!;
  Object.defineProperty(view, 'clientHeight', { value: 200 });
  view.getBoundingClientRect = () => new DOMRect(0, 10, 400, 220);
  row.getBoundingClientRect = () => new DOMRect(0, (600 - view.scrollTop) * 1.1, 400, 30);
  await act(async () => row.focus());
  const key = action === 'actions' ? 'F10' : action === 'preview' ? 'Enter' : action;
  const keys = { altKey: action === 'preview', shiftKey: action === 'actions' };
  await activate(dockCell(snapPath));
  await activate(dockCell(snapPath), 'contextmenu');
  expect(view.scrollTop).toBe(0);
  expect(await localKey(row, key, keys)).toBe(true);
  expect(document.activeElement).toBe(row);
  expect(row.getBoundingClientRect().top).toBeCloseTo(120);
  expect(container.querySelector('.files-body [aria-live]')?.textContent).toContain(snapPath);
  for (const init of [{ repeat: true }, { isComposing: true }, { keyCode: 229 }]) {
    await localKey(row, key, { ...keys, ...init });
  }
  expect(getContextMenuRequest()).toBeNull();
  expect(bridge.read).not.toHaveBeenCalled();
  expect(await localKey(row, key, keys)).toBe(true);
  if (action === 'actions') {
    expect(getContextMenuRequest()?.anchor).toBe(row);
    await act(async () => hideContextMenu());
    expect(bridge.read).not.toHaveBeenCalled();
  } else {
    await act(async () => { await vi.dynamicImportSettled(); });
    expect(bridge.read).toHaveBeenCalledTimes(1);
    expect(bridge.read).toHaveBeenCalledWith(snapPath);
  }
});

it.each(['F10', 'ContextMenu'])('retains the keyboard file menu through a queued list scroll (%s)', async key => {
  await openDockFiles();
  const view = container.querySelector<HTMLElement>('[data-files-tree]')!;
  const row = container.querySelector<HTMLElement>(dockCell(snapPath))!;
  view.getBoundingClientRect = () => new DOMRect(0, 10, 400, 220);
  row.getBoundingClientRect = () => new DOMRect(0, 186, 400, 30);
  const open = async () => {
    act(() => row.focus());
    expect(await localKey(row, key, { shiftKey: key === 'F10' })).toBe(true);
    expect(getContextMenuRequest()?.anchor).toBe(row);
    const item = document.querySelector<HTMLButtonElement>('[data-menu-item="file-preview-source"]')!;
    expect(document.activeElement).toBe(item);
    return item;
  };
  view.scrollTop = 156.5;
  const item = await open();
  const menu = getContextMenuRequest();
  act(() => { view.dispatchEvent(new Event('scroll')); });
  expect(getContextMenuRequest()).toBe(menu);
  expect(document.activeElement).toBe(item);
  await localKey(item, 'Escape');
  expect(document.activeElement).toBe(row);
  expect(view.scrollTop).toBe(156.5);
  await open();
  act(() => { view.dispatchEvent(new WheelEvent('wheel', { deltaY: 1 })); });
  expect(getContextMenuRequest()).toBeNull();
  await open();
  view.scrollTop++;
  act(() => { view.dispatchEvent(new Event('scroll')); });
  expect(getContextMenuRequest()).toBeNull();
  await activate(dockCell(snapPath), 'contextmenu');
  expect(getContextMenuRequest()?.anchor).toBe(row);
  act(() => { view.dispatchEvent(new Event('scroll')); });
  expect(getContextMenuRequest()).toBeNull();
  expect(bridge.read).not.toHaveBeenCalled();
});

it('blocks stale keyboard, context and click activation during refresh and waits for a reviewed retry', async () => {
  await openDockFiles();
  const row = container.querySelector<HTMLElement>(dockCell(snapPath))!;
  const other = container.querySelector<HTMLElement>(dockCell(otherSource))!;
  await act(async () => row.focus());
  await localKey(other, 'Enter');
  let reject!: (reason: Error) => void;
  returnListing(() => new Promise((_, failed) => { reject = failed; }));
  await activate('[aria-label="Refresh files"]');
  expect(row.closest('[aria-busy="true"]')).not.toBeNull();
  await localKey(row, 'Enter');
  await localKey(row, ' ');
  await localKey(row, 'Enter', { altKey: true });
  await localKey(row, 'F10', { shiftKey: true });
  await activate(dockCell(snapPath));
  await activate(dockCell(snapPath), 'contextmenu');
  expect(getContextMenuRequest()).toBeNull();
  expect(bridge.read).not.toHaveBeenCalled();
  await act(async () => reject(new Error('File listing interrupted')));
  expect(container.querySelector(dockCell(snapPath))).toBeNull();
  returnListing(async () => treeListing([otherSource]));
  await activate('.files-retry');
  await act(async () => row.click());
  expect(bridge.read).not.toHaveBeenCalled();
  await dockClick(dockCell(otherSource));
  expect(bridge.read).toHaveBeenCalledOnce();
  expect(bridge.read).toHaveBeenCalledWith(otherSource);
});

const directoryCalls = () => bridge.invoke.mock.calls.filter(([command]) => command === 'list_workspace_directory')
  .map(([, args]) => args);

async function openPagedFiles(page: () => Promise<unknown>, token = snapshotTicket, prompt = 'Files') {
  const original = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation(async (cmd: string, args: unknown) => {
    if (cmd === 'list_workspace_tree') return { ...treeListing(['src/old.rs', 'lib/sibling.rs'], true), git_ticket: token };
    if (cmd === 'list_workspace_directory') return page();
    if (cmd === 'cancel_workspace_file_search') return;
    return original(cmd, args);
  });
  await mount(prompt);
  await dockClick('.dock-trigger[aria-label="Open Files tab"]');
  expect(directoryCalls()).toEqual([]);
}

const branchPage = { folder: 'src', entries: [{ name: 'later.rs', directory: false }], next: null, selected: null };

it('browses missing root and folder pages with one listing identity, then explicitly opens the chosen source', async () => {
  const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  onTestFinished(() => { focus.mockRestore(); });
  const next = '1-' + 'a'.repeat(64);
  const replies = [
    { ...branchPage, folder: '', entries: [{ name: 'extra', directory: true }] },
    { ...branchPage, folder: 'extra', entries: [{ name: 'first.rs', directory: false }], next },
    { ...branchPage, folder: 'extra' },
  ];
  await openPagedFiles(async () => replies.shift());
  await activate('[data-directory-root]');
  const dir = container.querySelector<HTMLElement>(dockCell('extra'))!;
  expect(document.activeElement).toBe(dir);
  expect(container.querySelector(dockCell('src'))).toBeNull();
  expect(await localKey(dir, 'ArrowRight')).toBe(true);
  expect(dir.getAttribute('aria-expanded')).toBe('true');
  expect(container.querySelector(dockCell('extra/later.rs'))).toBeNull();
  await activate('[data-directory-more="extra"]');
  const file = container.querySelector<HTMLElement>(dockCell('extra/later.rs'))!;
  expect(document.activeElement).toBe(file);
  expect(container.querySelector(dockCell('extra/first.rs'))).not.toBeNull();
  expect(container.querySelector('[data-directory-more]')).toBeNull();
  const consumer = directoryCalls()[0].request.consumer;
  expect(consumer).toEqual(expect.any(String));
  expect(directoryCalls()).toEqual(['', 'extra', 'extra'].map((folder, index) => ({
    listingTicket: snapshotTicket, expectedWorkspace: '/work/demo',
    directory: { folder, focus: null, after: index === 2 ? next : null },
    request: { consumer, sequence: index + 1 },
  })));
  expect(readCalls().map(([command]) => command)).toEqual(['list_workspace_tree']);
  expect(await localKey(file, 'Enter')).toBe(true);
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(bridge.read).toHaveBeenCalledOnce();
  expect(bridge.read).toHaveBeenCalledWith('extra/later.rs');
  expect(JSON.stringify(localStorage)).not.toContain(snapshotTicket);
});

it.each(['success', 'wrong file', 'interrupt'])('reveals one exact omitted source only after its read on %s', async outcome => {
  let finish!: (page: unknown) => void;
  const path = 'extra/branch/last.rs';
  await openPagedFiles(() => new Promise(resolve => { finish = resolve; }), snapshotTicket, '[Last](' + path + ')');
  await dockClick(link);
  expect(bridge.read).toHaveBeenCalledWith(path);
  expect(directoryCalls()).toHaveLength(1);
  expect(directoryCalls()[0].directory).toEqual({ folder: 'extra/branch', focus: 'last.rs', after: null });
  expect(container.querySelector(dockCell(path))).toBeNull();
  const filter = container.querySelector<HTMLInputElement>('.files-filter input')!;
  if (outcome === 'interrupt') {
    await act(async () => filter.focus());
    await localKey(filter, 'ArrowDown');
  }
  const focused = document.activeElement;
  await act(async () => finish({ ...branchPage, folder: 'extra/branch', selected: outcome === 'wrong file' ? 'other.rs' : 'last.rs' }));
  const row = container.querySelector(dockCell(path));
  if (outcome === 'success') {
    expect(row?.getAttribute('aria-selected')).toBe('true');
    expect(row?.getAttribute('tabindex')).toBe('0');
  } else expect(row).toBeNull();
  expect(bridge.read).toHaveBeenCalledOnce();
  expect(directoryCalls()).toHaveLength(1);
  expect(document.activeElement).toBe(focused);
});

it.each(['escape', 'refresh', 'filter'])('cancels a pending branch on %s and ignores a late result', async action => {
  let finish!: (page: typeof branchPage) => void;
  await openPagedFiles(() => new Promise(resolve => { finish = resolve; }));
  await activate(dockCell('src'));
  expect(container.querySelector('[data-files-tree]')?.getAttribute('aria-busy')).toBe('true');
  expect(directoryCalls()).toHaveLength(1);
  await activate(dockCell('lib'));
  expect(directoryCalls()).toHaveLength(1);
  const filter = container.querySelector<HTMLInputElement>('.files-filter input')!;
  if (action === 'escape') expect(await localKey(filter, 'Escape')).toBe(true);
  if (action === 'refresh') await activate('[aria-label="Refresh files"]');
  if (action === 'filter') {
    await localInput(filter, 'later');
    await localInput(filter, '');
  }
  expect(bridge.invoke).toHaveBeenCalledWith('cancel_workspace_file_search', { request: directoryCalls()[0].request });
  await act(async () => finish(branchPage));
  expect(container.querySelector(dockCell('src/later.rs'))).toBeNull();
  expect(container.querySelector(dockCell('src'))?.getAttribute('aria-expanded')).toBe('false');
  expect(container.querySelector('[data-files-tree]')?.getAttribute('aria-busy')).toBe('false');
  expect(bridge.read).not.toHaveBeenCalled();
});

it.each(['native', 'hidden', 'foreign', 'selection'])('refuses a %s folder reply and retries without old rows', async reason => {
  let attempt = 0;
  await openPagedFiles(async () => {
    if (attempt++) return branchPage;
    if (reason === 'native') throw new Error('private.host.detail');
    if (reason === 'hidden') return { ...branchPage, entries: [...branchPage.entries, { name: '.env', directory: false }] };
    if (reason === 'foreign') return { ...branchPage, folder: 'lib' };
    return { ...branchPage, selected: 'other.rs' };
  });
  await activate(dockCell('src'));
  expect(container.querySelector('.files-notice')?.textContent).toContain('Folder unavailable');
  expect(container.textContent).not.toContain('private.host.detail');
  expect(container.querySelector(dockCell('src/later.rs'))).toBeNull();
  await activate('[data-directory-retry]');
  expect(container.querySelector(dockCell('src/later.rs'))).not.toBeNull();
  expect(container.querySelector(dockCell('src/old.rs'))).toBeNull();
  expect(directoryCalls()).toHaveLength(2);
  expect(bridge.read).not.toHaveBeenCalled();
});

it('keeps the sampled tree usable while an unavailable listing ticket requires Refresh', async () => {
  await openPagedFiles(async () => branchPage, 'invalid');
  expect(container.querySelector('.files-notice')?.textContent).toContain('Refresh Files');
  expect(container.querySelector('[data-directory-root]')).toBeNull();
  await activate(dockCell('src'));
  expect(container.querySelector(dockCell('src/old.rs'))).not.toBeNull();
  expect(directoryCalls()).toHaveLength(0);
});

it.each(['complete', 'truncated'])('retains only supported folder expansion after a %s refresh', async state => {
  const entries = ['src/nested/deep/main.rs', 'src/other/keep.rs'];
  await openDockFiles([], entries);
  for (const path of ['src/nested', 'src/nested/deep', 'src/other']) await activate(dockCell(path));
  returnListing(async () => treeListing(['src/other/keep.rs'], state === 'truncated'));
  await activate('[aria-label="Refresh files"]');
  expect(container.querySelector(dockCell('src/nested'))).toBeNull();
  returnListing(async () => treeListing(entries));
  await activate('[aria-label="Refresh files"]');
  expect(container.querySelector(dockCell('src/other/keep.rs'))).not.toBeNull();
  expect(container.querySelector(dockCell('src/nested'))?.getAttribute('aria-expanded')).toBe(String(state === 'truncated'));
  if (state === 'complete') {
    await activate(dockCell('src/nested'));
    expect(container.querySelector(dockCell('src/nested/deep'))?.getAttribute('aria-expanded')).toBe('false');
  } else expect(container.querySelector(dockCell(entries[0]!))).not.toBeNull();
  expect(bridge.read).not.toHaveBeenCalled();
});

it.each(['removed', 'empty', 'moved', 'dialog', 'background', 'retry'])(
  'recovers the tree keyboard location only while Files owns focus on %s', async outcome => {
    const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
    onTestFinished(() => { focus.mockRestore(); });
    await openDockFiles([], ['src/a.rs', 'src/b.rs', 'src/c.rs']);
    const active = container.querySelector<HTMLElement>(dockCell('src/b.rs'))!;
    const editor = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
    await act(async () => active.focus());
    let finish!: (listing: ReturnType<typeof treeListing>) => void;
    let fail!: (error: Error) => void;
    returnListing(() => new Promise((resolve, reject) => { finish = resolve; fail = reject; }));
    await activate('[aria-label="Refresh files"]');
    if (outcome === 'moved') await act(async () => editor.focus());
    if (outcome === 'background') focus.mockReturnValue(false);
    if (outcome === 'dialog') {
      const dialog = document.createElement('div');
      dialog.setAttribute('aria-modal', 'true');
      document.body.append(dialog);
      onTestFinished(() => dialog.remove());
    }
    if (outcome === 'retry') {
      await act(async () => fail(new Error('Tree interrupted')));
      const retry = container.querySelector<HTMLButtonElement>('.files-retry')!;
      expect(document.activeElement).toBe(retry);
      await activate('.files-retry');
      expect(retry.getAttribute('aria-disabled')).toBe('true');
      expect(document.activeElement).toBe(retry);
    }
    await act(async () => finish(treeListing(outcome === 'empty' ? [] : ['src/a.rs', 'src/c.rs'])));
    expect(bridge.read).not.toHaveBeenCalled();
    if (outcome === 'moved') expect(document.activeElement).toBe(editor);
    else if (outcome === 'empty') expect(document.activeElement).toBe(container.querySelector('.files-filter input'));
    else if (outcome === 'dialog' || outcome === 'background') {
      expect(document.activeElement?.closest('[data-files-panel]')).toBeNull();
    } else {
      const next = container.querySelector<HTMLElement>(dockCell('src/c.rs'))!;
      expect(document.activeElement).toBe(next);
      expect(next.tabIndex).toBe(0);
      await localKey(next, 'ArrowUp');
      expect(document.activeElement).toBe(container.querySelector(dockCell('src/a.rs')));
    }
  });

it('tree paging moves roving focus by measured rows only, without reading files or stealing modified keys', async () => {
  await openDockFiles([], Array.from({ length: 30 }, (_, i) => 'src/' + String(i).padStart(2, '0') + '.rs'));
  const view = container.querySelector<HTMLElement>('[data-files-tree]')!;
  const rows = [...view.querySelectorAll<HTMLElement>('[role="treeitem"]')];
  Object.defineProperty(view, 'clientHeight', { value: 280 });
  view.getBoundingClientRect = () => new DOMRect(0, 0, 400, 336);
  rows.forEach((row, i) => {
    row.getBoundingClientRect = () => new DOMRect(0, (i * 28 - view.scrollTop) * 1.2, 400, 32.4);
  });
  await act(async () => rows[3]!.focus());
  for (const init of [{ shiftKey: true }, { isComposing: true }, { ctrlKey: true }, { altKey: true }]) {
    expect(await localKey(rows[3]!, 'PageDown', init)).toBe(false);
  }
  expect(await localKey(rows[4]!, 'PageDown')).toBe(false);
  expect(document.activeElement).toBe(rows[3]);
  expect(await localKey(rows[3]!, 'PageDown')).toBe(true);
  expect(document.activeElement).toBe(rows[12]);
  expect(rows[12]!.tabIndex).toBe(0);
  expect(view.scrollTop).toBeCloseTo(252);
  expect(await localKey(rows[12]!, 'PageUp')).toBe(true);
  expect(document.activeElement).toBe(rows[3]);
  expect(view.scrollTop).toBeCloseTo(0);
  expect(bridge.read).not.toHaveBeenCalled();
});

it.each(['Enter', ' '])('opens only the current tree row on a deliberate %j key', async key => {
  await openDockFiles();
  const first = container.querySelector<HTMLElement>(dockCell(snapPath))!;
  const next = container.querySelector<HTMLElement>(dockCell(otherSource))!;
  act(() => first.focus());
  for (const init of [{ isComposing: true }, { keyCode: 229 }, { repeat: true }]) {
    await localKey(first, key, init);
  }
  const cancelled = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true });
  cancelled.preventDefault();
  act(() => { first.dispatchEvent(cancelled); });
  await localKey(first, 'ArrowDown', { isComposing: true });
  expect(document.activeElement).toBe(first);
  act(() => next.focus());
  await localKey(first, key);
  expect(document.activeElement).toBe(next);
  expect(bridge.read).not.toHaveBeenCalled();
  expect(container.querySelector('.file-viewer-layer')).toBeNull();
  expect(loadFileTabs()).toEqual([]);
  await localKey(next, key);
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(otherSource);
  expect(container.querySelector('.file-tab-label[aria-selected=true]')?.getAttribute('aria-label')).toBe(otherSource);
});

it('rejects an older tree key while the directory refresh replaces the selected path', async () => {
  await openDockFiles();
  const previous = container.querySelector<HTMLElement>(dockCell(snapPath))!;
  let finish!: (value: ReturnType<typeof treeListing>) => void;
  returnListing(() => new Promise(resolve => { finish = resolve; }));
  await activate('[aria-label="Refresh files"]');
  act(() => previous.focus());
  expect(document.activeElement).toBe(previous);
  await localKey(previous, 'Enter');
  expect(bridge.read).not.toHaveBeenCalled();
  await act(async () => finish(treeListing(['src/renamed.rs', 'docs/lines.rs'])));
  const current = container.querySelector<HTMLElement>(dockCell('src/renamed.rs'))!;
  act(() => current.focus());
  await localKey(previous, ' ');
  expect(previous.isConnected).toBe(false);
  expect(bridge.read).not.toHaveBeenCalled();
  await localKey(current, 'Enter');
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith('src/renamed.rs');
});

function watchFilterSearch(matches: () => string[]) {
  const original = bridge.invoke.getMockImplementation()!;
  const searches: string[] = [];
  let acknowledge: (() => void) | undefined;
  bridge.invoke.mockImplementation((name, args) => {
    if (name !== 'search_workspace_files') return original(name, args);
    searches.push(args.query);
    acknowledge?.();
    acknowledge = undefined;
    return Promise.resolve(treeListing(matches()).files);
  });
  async function filterTurn(action: () => Promise<unknown>) {
    const searched = new Promise<void>(resolve => { acknowledge = resolve; });
    await action();
    await act(async () => { await searched; });
  }
  return { searches, filterTurn };
}

it.each(['F10', 'ContextMenu'])('keeps the filtered Files menu on the exact active result after paging (%s)', async key => {
  await openDockFiles();
  const { filterTurn } = watchFilterSearch(() => [snapPath, otherSource]);
  const field = container.querySelector<HTMLInputElement>('.files-filter input')!;
  act(() => field.focus());
  await filterTurn(() => localInput(field, '.rs'));
  const list = container.querySelector<HTMLElement>('.files-filter-results')!;
  const last = list.lastElementChild as HTMLElement;
  Object.defineProperty(list, 'clientHeight', { value: 100 });
  field.getBoundingClientRect = () => new DOMRect(0, 0, 320, 30);
  list.getBoundingClientRect = () => new DOMRect(0, 40, 320, 100);
  list.firstElementChild!.getBoundingClientRect = () => new DOMRect(0, 40 - list.scrollTop, 320, 30);
  last.getBoundingClientRect = () => new DOMRect(0, 200 - list.scrollTop, 320, 30);
  Object.defineProperty(last, 'offsetTop', { value: 160 });
  await localKey(field, 'PageDown');
  expect(list.scrollTop).toBeGreaterThan(0);
  expect(list.scrollTop).toBe(160);
  expect(field.getAttribute('aria-activedescendant')).toBe(last.id);
  field.setSelectionRange(1, 3, 'backward');
  const open = async () => {
    expect(await localKey(field, key, { shiftKey: key === 'F10' })).toBe(true);
    expect(getContextMenuRequest()?.anchor).toBe(field);
    const item = document.querySelector<HTMLButtonElement>('[data-menu-item="file-preview-source"]')!;
    expect(document.activeElement).toBe(item);
    return item;
  };
  const item = await open();
  act(() => { list.dispatchEvent(new Event('scroll')); });
  expect(document.activeElement).toBe(item);
  await localKey(item, 'Escape');
  expect(document.activeElement).toBe(field);
  expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([1, 3, 'backward']);
  await open();
  last.setAttribute('aria-selected', 'false');
  act(() => { list.dispatchEvent(new Event('scroll')); });
  expect(getContextMenuRequest()).toBeNull();
  expect(bridge.read).not.toHaveBeenCalled();
});

it('keeps the last matching file reachable as the first saved tab reduces the filter height', async () => {
  let notify!: () => void;
  vi.stubGlobal('ResizeObserver', class {
    constructor(readonly callback: () => void) {}
    observe(node: Element) { if (node.matches('.files-filter-results')) notify = this.callback; }
    unobserve() {}
    disconnect() {}
  });
  await openDockFiles();
  const { searches, filterTurn } = watchFilterSearch(() => [snapPath, otherSource]);
  const field = container.querySelector<HTMLInputElement>('.files-filter input')!;
  act(() => field.focus());
  await filterTurn(() => localInput(field, '.rs'));
  const list = container.querySelector<HTMLElement>('.files-filter-results')!;
  const last = list.lastElementChild as HTMLElement;
  const height = () => container.querySelector('.dock-file-tab') ? 60 : 100;
  Object.defineProperty(list, 'clientHeight', { get: height });
  list.getBoundingClientRect = () => new DOMRect(0, 40, 320, height());
  last.getBoundingClientRect = () => new DOMRect(0, 110 - list.scrollTop, 320, 30);
  await localKey(field, 'ArrowUp');
  expect(field.getAttribute('aria-activedescendant')).toBe(last.id);
  expect(list.clientHeight).toBe(100);
  await localKey(field, 'Enter');
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(otherSource);
  expect(list.clientHeight).toBe(60);
  const viewer = document.activeElement;
  act(() => { notify(); });
  expect(document.activeElement).toBe(viewer);
  expect(list.scrollTop).toBe(40);
  expect(last.getBoundingClientRect().bottom).toBe(list.getBoundingClientRect().bottom);
  await activate('button[aria-label="Close file viewer"]');
  await act(async () => { await new Promise<void>(resolve => requestAnimationFrame(() => resolve())); });
  expect(document.activeElement).toBe(field);
  expect(field.getAttribute('aria-activedescendant')).toBe(last.id);
  expect(bridge.read).toHaveBeenCalledTimes(1);
  await localKey(field, 'Enter');
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(bridge.read.mock.calls.map(([path]) => path)).toEqual([otherSource, otherSource]);
  expect(searches).toEqual(['.rs']);
});

it.each(['same path', 'changed directory'])(
  'restores a parked file filter only against fresh results (%s)', async change => {
    await openDockFiles();
    let paths = [snapPath, otherSource];
    const { searches, filterTurn } = watchFilterSearch(() => paths);
    const field = container.querySelector<HTMLInputElement>('.files-filter input')!;
    const selected = () => container.querySelector<HTMLElement>('[data-filter-path][aria-selected=true]')?.dataset.filterPath;
    act(() => field.focus());
    await filterTurn(() => localInput(field, '.rs'));
    await localKey(field, 'ArrowDown');
    expect(selected()).toBe(otherSource);
    await localKey(field, 'F10', { shiftKey: true });
    await act(async () => document.querySelector<HTMLButtonElement>('[data-menu-item="file-preview-source"]')!.click());
    await act(async () => { await vi.dynamicImportSettled(); });
    expect(bridge.read).toHaveBeenCalledExactlyOnceWith(otherSource);
    expect(container.querySelector<HTMLElement>('#dock-files-tree')?.hidden).toBe(true);
    expect(loadFileTabs()).toEqual([]);
    paths = change === 'same path' ? [otherSource, snapPath] : ['docs/树 café.rs', snapPath];
    await filterTurn(() => activate('.source-snapshot [aria-label="Show file tree"]'));
    expect(container.querySelector('.files-filter input')).toBe(field);
    expect(field.value).toBe('.rs');
    expect(document.activeElement?.id).toBe('dock-tab-files');
    expect(searches).toEqual(['.rs', '.rs']);
    expect(selected()).toBe(change === 'same path' ? otherSource : undefined);
    act(() => field.focus());
    if (change === 'changed directory') {
      await localKey(field, 'Enter');
      expect(container.querySelector('.file-viewer-layer')).toBeNull();
    }
    expect(bridge.read).toHaveBeenCalledTimes(1);
    expect(JSON.stringify(localStorage)).not.toContain(otherSource);
  },
);

it.each(['keyboard', 'pointer', 'compact'])(
  'previews only a deliberately chosen eligible filter result (%s)', async trigger => {
    if (trigger === 'compact') vi.stubGlobal('matchMedia', (q: string) => ({
      matches: q.includes('max-width: 1100px'), addEventListener: vi.fn(), removeEventListener: vi.fn(),
    }));
    await openDockFiles();
    const { filterTurn } = watchFilterSearch(() => [snapPath, otherSource, 'src/pic.png']);
    const field = container.querySelector<HTMLInputElement>('.files-filter input')!;
    act(() => field.focus());
    await filterTurn(() => localInput(field, 'src'));
    const eye = (path: string) => '[data-filter-path="' + path + '"] [data-files-preview]';
    expect(container.querySelector(eye('src/pic.png'))).toBeNull();
    await localKey(field, 'ArrowDown');
    if (trigger === 'compact') {
      expect(container.querySelector(eye(otherSource))).toBeNull();
      expect(field.getAttribute('aria-keyshortcuts')).not.toContain('Alt+Enter');
      await localKey(field, 'Enter', { altKey: true });
      expect(bridge.read).not.toHaveBeenCalled();
      await localKey(field, 'Enter');
      await act(async () => { await vi.dynamicImportSettled(); });
      expect(container.querySelector('.file-viewer-layer')).not.toBeNull();
      expect(bridge.read).toHaveBeenCalledExactlyOnceWith(otherSource);
      const restored = new Promise<void>(resolve => field.addEventListener('focus', () => resolve(), { once: true }));
      await activate('.file-viewer-close');
      await act(async () => { await restored; });
      expect(document.activeElement).toBe(field);
      return;
    }
    expect(field.getAttribute('aria-keyshortcuts')).toContain('Shift+Enter Shift+F10 Alt+Enter');
    expect(field.getAttribute('aria-description')).toContain('Alt+Enter previews beside chat.');
    await activate(eye(otherSource), 'click', { ctrlKey: true });
    expect(bridge.read).not.toHaveBeenCalled();
    if (trigger === 'keyboard') expect(await localKey(field, 'Enter', { altKey: true })).toBe(true);
    else await activate(eye(otherSource));
    await act(async () => { await vi.dynamicImportSettled(); });
    expect(bridge.read).toHaveBeenCalledExactlyOnceWith(otherSource);
    expect(container.querySelector('.source-snapshot-title strong')?.textContent).toBe(otherSource);
    expect(container.querySelector('.file-viewer-layer')).toBeNull();
    expect(loadFileTabs()).toEqual([]);
    expect(bridge.invoke.mock.calls.some(([cmd]) => cmd === 'send_prompt')).toBe(false);
  },
);

it.each([
  ['sibling', ['src/lib/new.rs'], 'src/lib'],
  ['parent became a file', ['src/lib', 'src/spare.rs'], 'src'],
  ['branch removed', ['docs/old.rs'], null],
  ['hidden', ['src/lib/.old.rs'], null],
  ['ignored', ['src/lib/node_modules/old.rs'], null],
  ['duplicate', ['src/lib/a.ts', 'src/lib/a.ts'], null],
  ['truncated', ['src/lib/other.rs'], null],
  ['inconsistent label', ['src/lib/other.rs'], null],
  ['empty', [], null],
  ['new kind', ['src/lib/old.rs/new.rs'], 'src/lib'],
  ['stale ticket', ['src/lib/new.rs'], null],
  ['missing truncation flag', ['src/lib/new.rs'], null],
] as const)('recovers a removed tree row from a verified visible folder or the Files tab: %s', async (reason, paths, target) => {
  const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  onTestFinished(() => { focus.mockRestore(); });
  await openDockFiles([], ['src/lib/old.rs', 'src/spare.rs']);
  await activate(dockCell('src/lib'));
  const row = container.querySelector<HTMLElement>(dockCell('src/lib/old.rs'))!;
  act(() => row.focus());
  const listing = treeListing([...paths], reason === 'truncated');
  if (reason === 'inconsistent label') listing.files[0]!.name = 'elsewhere';
  if (reason === 'missing truncation flag') Reflect.deleteProperty(listing, 'truncated');
  returnListing(async () => reason === 'stale ticket' ? { ...listing, git_ticket: 'bad' } : listing);
  await activate('[aria-label="Refresh files"]');
  expect(row.isConnected).toBe(reason === 'new kind');
  if (reason === 'new kind') expect(row.dataset.treeKind).toBe('directory');
  const current = container.querySelector<HTMLElement>(target ? dockCell(target)
    : reason === 'empty' ? '.files-filter input' : '#dock-tab-files')!;
  expect(document.activeElement).toBe(current);
  expect(current.tabIndex).toBe(0);
  if (target) expect(current.dataset.treeKind).toBe('directory');
  expect(readCalls().map(([name]) => name)).toEqual(['list_workspace_tree', 'list_workspace_tree']);
  expect(bridge.read).not.toHaveBeenCalled();
  expect(loadFileTabs()).toEqual([]);
});

it('retains the focused Files retry only for a primary press and yields to a later move to the filter', async () => {
  const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  onTestFinished(() => { focus.mockRestore(); });
  await openDockFiles();
  act(() => container.querySelector<HTMLElement>(dockCell(snapPath))!.focus());
  returnListing(async () => { throw new Error('Listing interrupted'); });
  await activate('[aria-label="Refresh files"]');
  const retry = container.querySelector<HTMLButtonElement>('.files-retry')!;
  expect(document.activeElement).toBe(retry);
  const press = (init: MouseEventInit) => {
    const event = new MouseEvent('mousedown', { bubbles: true, cancelable: true, ...init });
    act(() => { retry.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  expect(press({ button: 0 })).toBe(true);
  expect(press({ button: 2 })).toBe(false);
  expect(press({ ctrlKey: true })).toBe(false);
  expect(press({ shiftKey: true })).toBe(false);
  expect(readCalls().map(([name]) => name)).toEqual(['list_workspace_tree', 'list_workspace_tree']);
  let done!: (result: ReturnType<typeof treeListing>) => void;
  returnListing(() => new Promise(resolve => { done = resolve; }));
  await activate('.files-retry');
  expect(document.activeElement).toBe(retry);
  const input = container.querySelector<HTMLInputElement>('.files-filter input')!;
  act(() => input.focus());
  expect(press({ button: 0 })).toBe(false);
  await act(async () => done(treeListing([otherSource])));
  expect(document.activeElement).toBe(input);
  expect(bridge.read).not.toHaveBeenCalled();
});

it.each(['blur', 'hidden', 'filter', 'navigation', 'permission', 'double refresh'] as const)(
  'does not steal tree focus or revive a stale listing after %s', async reason => {
    const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
    onTestFinished(() => { focus.mockRestore(); });
    await openDockFiles();
    const previous = container.querySelector<HTMLElement>(dockCell(snapPath))!;
    const pending: ((result: ReturnType<typeof treeListing>) => void)[] = [];
    returnListing(() => new Promise(resolve => pending.push(resolve)));
    act(() => previous.focus());
    await activate('[aria-label="Refresh files"]');
    expect(document.activeElement).toBe(previous);
    if (reason === 'blur') act(() => { window.dispatchEvent(new Event('blur')); });
    if (reason === 'hidden') {
      const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
      try { await act(async () => { document.dispatchEvent(new Event('visibilitychange')); }); }
      finally { hidden.mockRestore(); }
    }
    if (reason === 'filter') act(() => container.querySelector<HTMLInputElement>('[aria-label="Filter workspace files"]')!.focus());
    if (reason === 'navigation') act(() => container.querySelector<HTMLElement>(dockCell(otherSource))!.focus());
    if (reason === 'permission') {
      await act(async () => bridge.agent!({ payload: { type: 'permission_requested', request: {
        id: 'read', action: 'read', session_id: SESSION_ID, target: '/work/demo/private', description: 'Incoming read.',
      } } }));
      expect(container.querySelector('.permission-dialog')).not.toBeNull();
    }
    if (reason === 'double refresh') {
      await activate('[aria-label="Refresh files"]');
      await act(async () => pending[1]!(treeListing(['src/new.rs'])));
      expect(document.activeElement).toBe(container.querySelector(dockCell('src')));
    }
    const owner = document.activeElement;
    await act(async () => pending[0]!(treeListing(['src/stale.rs', otherSource])));
    expect(previous.isConnected).toBe(false);
    expect(document.activeElement).toBe(owner === previous ? document.body : owner);
    if (reason === 'double refresh') {
      expect(container.querySelector(dockCell('src/new.rs'))).not.toBeNull();
      expect(container.querySelector(dockCell('src/stale.rs'))).toBeNull();
    }
    expect(bridge.read).not.toHaveBeenCalled();
    expect(loadFileTabs()).toEqual([]);
  },
);

it('opens one temporary source beside chat, saves just a path on Keep, and rereads on explicit activation', async () => {
  await openDockFiles();
  expect(container.querySelector(eye('src/pic.png'))).toBeNull();
  expect(container.querySelector(eye('src'))).toBeNull();
  const row = container.querySelector<HTMLElement>(dockCell(otherSource))!;
  expect(row.getAttribute('aria-keyshortcuts')).toContain('Alt+Enter');
  expect(row.getAttribute('aria-keyshortcuts')).toContain('Shift+Enter');
  await act(async () => row.focus());
  for (const init of [{ repeat: true }, { isComposing: true }]) {
    await localKey(row, 'Enter', { altKey: true, ...init });
  }
  await activate(eye(otherSource), 'click', { ctrlKey: true });
  expect(bridge.read).not.toHaveBeenCalled();
  expect(await localKey(row, 'Enter', { altKey: true })).toBe(true);
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(bridge.invoke).toHaveBeenCalledWith('read_workspace_file', { path: otherSource, viewerWorkspace: '/work/demo' });
  expect(container.querySelector(dockedSource)?.textContent).toContain('three');
  expect(container.querySelector('.file-viewer-layer')).toBeNull();
  expect(container.querySelector('.dock-file-tab[data-temporary]')).not.toBeNull();
  expect(loadFileTabs()).toEqual([]);
  await activate('.dock-file-keep');
  expect(loadFileTabs()[0]?.paths).toEqual([otherSource]);
  expect(container.querySelector('.dock-file-keep')).toBeNull();
  await activate(tabLabel(1));
  expect(bridge.read).toHaveBeenCalledTimes(1);
  await dockClick('.source-snapshot [aria-label="Show file tree"]');
  expect(container.querySelector(dockCell('src'))?.getAttribute('aria-expanded')).toBe('true');
  expect(container.querySelector(dockCell(otherSource))?.getAttribute('tabindex')).toBe('0');
  expect(document.activeElement?.id).toBe('dock-tab-files');
  await activate(dockCell('src'));
  expect(container.querySelector(dockCell(otherSource))).toBeNull();
  await activate(dockCell('src'));
  await dockClick(eye(snapPath));
  expect(container.querySelectorAll('.dock-file-tab')).toHaveLength(2);
  expect(loadFileTabs()[0]?.paths).toEqual([otherSource]);
  const temporary = container.querySelector<HTMLButtonElement>(tabLabel(2))!;
  await act(async () => temporary.focus());
  expect(await localKey(temporary, 'ArrowRight')).toBe(true);
  const saved = container.querySelector<HTMLButtonElement>(tabLabel(1))!;
  expect(document.activeElement).toBe(saved);
  expect(bridge.read).toHaveBeenCalledTimes(2);
  bridge.read.mockResolvedValueOnce({ ...source(otherSource), copy_ticket: snapshotTicket, content: 'fresh', size: 5 });
  expect(await localKey(saved, 'Enter')).toBe(true);
  expect(container.querySelector(dockedSource)?.textContent).toContain('fresh');
  expect(container.querySelectorAll('.dock-file-tab')).toHaveLength(1);
  expect(loadFileTabs()[0]?.closed).toEqual([]);
  expect(JSON.stringify(localStorage)).not.toContain(snapPath);
  expect(JSON.stringify(localStorage)).not.toContain(snapshotTicket);
  expect(JSON.stringify(localStorage)).not.toContain('fresh');
  expect(readCalls().map(([name]) => name)).toEqual([
    'list_workspace_tree', 'read_workspace_file', 'list_workspace_tree', 'read_workspace_file', 'read_workspace_file',
  ]);
});

it('keeps only the displayed temporary file on double-click and never rereads or persists its snapshot', async () => {
  await openDockFiles([snapPath]);
  await dockClick(eye(otherSource));
  const code = container.querySelector('.source-snapshot .file-viewer-code')!;
  const temporary = tabLabel(2);
  await activate(temporary, 'click', { detail: 1 });
  expect(loadFileTabs()[0]?.paths).toEqual([snapPath]);
  await activate(temporary, 'click', { detail: 2 });
  await activate(temporary, 'dblclick', { detail: 2 });
  expect(loadFileTabs()[0]).toEqual({
    workspace: '/work/demo', root: SESSION_ID, paths: [snapPath, otherSource], active: otherSource, closed: [],
  });
  expect(container.querySelector('.dock-file-keep')).toBeNull();
  expect(container.querySelector('.dock-file-tab[data-temporary]')).toBeNull();
  expect(container.querySelector('.source-snapshot .file-viewer-code')).toBe(code);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(otherSource);
  expect(JSON.stringify(localStorage)).not.toContain(snapshotTicket);
  await dockClick('.source-snapshot [aria-label="Show file tree"]');
  await dockClick(eye(snapPath));
  expect(bridge.read.mock.calls).toEqual([[otherSource], [snapPath]]);
  expect(loadFileTabs()[0]?.paths).toEqual([snapPath, otherSource]);
});

it('previews the exact path from the keyboard menu, without retaining hidden menu or tab actions', async () => {
  await openDockFiles([otherSource]);
  const row = container.querySelector<HTMLElement>(dockCell(snapPath))!;
  await act(async () => row.focus());
  expect(await localKey(row, 'F10', { shiftKey: true })).toBe(true);
  const action = document.querySelector<HTMLButtonElement>('[data-menu-item="file-preview-source"]')!;
  expect(action.textContent).toContain('Preview beside chat');
  expect(bridge.read).not.toHaveBeenCalled();
  await act(async () => { action.click(); });
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(snapPath);
  const keep = container.querySelector<HTMLButtonElement>('.dock-file-keep')!;
  const saved = container.querySelector<HTMLButtonElement>(tabLabel(1))!;
  await activate(tabLabel(1), 'click', { ctrlKey: true });
  await activate(tabLabel(1), 'auxclick', { shiftKey: true, button: 1 });
  expect(bridge.read).toHaveBeenCalledTimes(1);
  await changeSource(snapPath);
  await act(async () => { action.click(); keep.click(); saved.click(); });
  expect(bridge.read).toHaveBeenCalledTimes(1);
  expect(loadFileTabs()[0]?.paths).toEqual([otherSource]);
  expect(container.querySelector(dockedSource)).toBeNull();
  expect(container.querySelector('.dock-file-tabs')).toBeNull();
});

async function chooseDockTabAction(position: number, id: string, pointer = false) {
  const selector = tabLabel(position);
  const button = container.querySelector<HTMLButtonElement>(selector)!;
  if (pointer) await activate(selector, 'contextmenu');
  else {
    await act(async () => button.focus());
    expect(await localKey(button, 'F10', { shiftKey: true })).toBe(true);
  }
  expect(getContextMenuRequest()?.anchor).toBe(button);
  const item = document.querySelector<HTMLButtonElement>('[data-menu-item="' + id + '"]')!;
  expect(item.disabled).toBe(false);
  await act(async () => item.click());
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(getContextMenuRequest()).toBeNull();
}

it('moves a saved Files label through its keys and menu without switching or losing the preview', async () => {
  await openDockFiles([snapPath, otherSource]);
  await dockClick(eye(otherSource));
  const code = container.querySelector('.source-snapshot .file-viewer-code');
  const first = container.querySelector<HTMLButtonElement>(tabLabel(1))!;
  await act(async () => first.focus());
  const cell = clippedTab(first, 260.25);
  expect(await localKey(first, 'ArrowRight', { altKey: true })).toBe(true);
  expect(cell.scrollIntoView).toHaveBeenCalledTimes(1);
  expect(loadFileTabs()[0]?.paths).toEqual([snapPath, otherSource]);
  expect(await localKey(first, 'ArrowRight', { altKey: true })).toBe(true);
  expect(loadFileTabs()[0]).toMatchObject({ paths: [otherSource, snapPath], active: otherSource, closed: [] });
  expect(document.activeElement).toBe(first);
  await chooseDockTabAction(2, 'left', true);
  expect(container.querySelector(tabLabel(1))).toBe(first);
  expect(document.activeElement).toBe(first);
  expect(loadFileTabs()[0]).toMatchObject({ paths: [snapPath, otherSource], active: otherSource, closed: [] });
  expect(container.querySelector('.source-snapshot .file-viewer-code')).toBe(code);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(otherSource);
});

it.each(['others', 'close-right'])('keeps focus on the retained Files label after %s removes the source', async id => {
  const third = 'src/third.rs';
  await openDockFiles([snapPath, otherSource, third]);
  await dockClick(tabLabel(3));
  expect(container.querySelector(dockedSource)).not.toBeNull();
  await chooseDockTabAction(2, id);
  const paths = id === 'others' ? [otherSource] : [snapPath, otherSource];
  const closed = id === 'others' ? [snapPath, third] : [third];
  expect(loadFileTabs()[0]).toMatchObject({ paths, closed, active: otherSource });
  expect(container.querySelector(dockedSource)).toBeNull();
  expect(document.activeElement).toBe(container.querySelector(tabLabel(paths.length)));
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(third);
  await chooseDockTabAction(paths.length, 'reopen');
  expect(bridge.read.mock.calls).toEqual([[third], [closed[0]]]);
  expect(loadFileTabs()[0]).toMatchObject({ paths: [...paths, closed[0]], closed: closed.slice(1) });
  expect(container.querySelector(dockedSource)).not.toBeNull();
});

it('keeps a temporary preview out of group closes and both scoped file pickers', async () => {
  const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  try {
    const first = 'src/a.rs';
    await openDockFiles([first, snapPath]);
    await dockClick(eye(otherSource));
    const code = container.querySelector('.source-snapshot .file-viewer-code');
    const label = container.querySelector(tabLabel(1));
    await chooseDockTabAction(1, 'close-right');
    expect(loadFileTabs()[0]).toMatchObject({ paths: [first], closed: [snapPath], active: first });
    for (const [id, path] of [['open-list', first], ['closed-list', snapPath]]) {
      await chooseDockTabAction(1, id);
      const query = container.querySelector<HTMLInputElement>('.quick-open-input')!;
      expect(document.activeElement).toBe(query);
      expect([...container.querySelectorAll('.quick-open-row')].map(x => x.getAttribute('data-path'))).toEqual([path]);
      await localKey(query, 'Escape');
      await act(async () => { await new Promise<void>(resolve => requestAnimationFrame(() => resolve())); });
      expect(document.activeElement).toBe(label);
    }
    expect(container.querySelector('.source-snapshot .file-viewer-code')).toBe(code);
    expect(container.querySelector('.dock-file-tab[data-temporary]')?.textContent).toContain('树 café.rs');
    expect(bridge.read).toHaveBeenCalledExactlyOnceWith(otherSource);
    expect(readCalls().map(([name]) => name)).toEqual(['list_workspace_tree', 'read_workspace_file']);
  } finally { focus.mockRestore(); }
});

it.each(['watch', 'workspace', 'pick'])('retires a source on %s during file lookup without reviving its label', async reason => {
  const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  try {
    await openDockFiles([snapPath]);
    await dockClick(eye(otherSource));
    const label = container.querySelector<HTMLButtonElement>(tabLabel(1))!;
    const snapshot = container.querySelector(dockedSource)!;
    if (reason === 'workspace') {
      await act(async () => label.focus());
      await pickerKey('p');
    } else {
      await chooseDockTabAction(1, 'open-list');
      expect(container.querySelector(dockedSource)).toBe(snapshot);
      if (reason === 'watch') await changeSource(otherSource);
      else await activate('.quick-open-row[data-path="' + snapPath + '"]');
    }
    expect(label.isConnected).toBe(false);
    expect(container.querySelector(dockedSource)).toBeNull();
    if (reason === 'pick') {
      expect(container.querySelector('.file-viewer-layer')).not.toBeNull();
      expect(bridge.read.mock.calls).toEqual([[otherSource], [snapPath]]);
    } else {
      const query = container.querySelector<HTMLInputElement>('.quick-open-input')!;
      expect(document.activeElement).toBe(query);
      await localKey(query, 'Escape');
      await act(async () => { await new Promise<void>(resolve => requestAnimationFrame(() => resolve())); });
      expect(container.querySelector('.dock-file-tabs')).toBeNull();
      expect(document.activeElement).toBe(container.querySelector('.workbench-scroll'));
      expect(bridge.read).toHaveBeenCalledExactlyOnceWith(otherSource);
    }
    expect(document.activeElement).not.toBe(label);
    expect(loadFileTabs()[0]?.paths).toEqual([snapPath]);
  } finally { focus.mockRestore(); }
});

it('opens saved paths in the normal viewer on compact layouts and keeps temporary preview controls hidden', async () => {
  vi.stubGlobal('matchMedia', (q: string) => ({
    matches: q.includes('max-width: 1100px'), addEventListener: vi.fn(), removeEventListener: vi.fn(),
  }));
  await openDockFiles([otherSource]);
  const row = container.querySelector<HTMLElement>(dockCell(snapPath))!;
  expect(container.querySelector(eye(snapPath))).toBeNull();
  expect(row.getAttribute('aria-keyshortcuts')).not.toContain('Alt+Enter');
  await act(async () => row.focus());
  await localKey(row, 'Enter', { altKey: true });
  expect(bridge.read).not.toHaveBeenCalled();
  await dockClick(tabLabel(1));
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(otherSource);
  expect(container.querySelector('.file-viewer-layer')).not.toBeNull();
  expect(container.querySelector(dockedSource)).toBeNull();
});

function clippedTab(button: HTMLButtonElement, left: number) {
  const cell = button.parentElement!;
  const strip = cell.parentElement!;
  strip.getBoundingClientRect = () => new DOMRect(100, 20, 250, 30);
  cell.getBoundingClientRect = () => new DOMRect(left, 22, 100, 26);
  cell.scrollIntoView = vi.fn(() => { left = 100; });
  return cell;
}

it.each(['Enter', ' ', 'Delete'])('reveals the exact clipped dock path before a fresh %j action', async key => {
  await openDockFiles([snapPath, otherSource]);
  const saved = container.querySelector<HTMLButtonElement>(tabLabel(2))!;
  await act(async () => saved.focus());
  const cell = clippedTab(saved, key === 'Delete' ? 260.25 : -10);
  expect(await localKey(saved, key)).toBe(true);
  expect(cell.scrollIntoView).toHaveBeenCalledExactlyOnceWith({ block: 'nearest', inline: 'nearest' });
  expect(document.activeElement).toBe(saved);
  expect(await localKey(saved, key, { repeat: true })).toBe(true);
  expect(bridge.read).not.toHaveBeenCalled();
  expect(loadFileTabs()[0].paths).toEqual([snapPath, otherSource]);
  expect(await localKey(saved, key)).toBe(true);
  if (key === 'Delete') {
    expect(loadFileTabs()[0].paths).toEqual([snapPath]);
    expect(bridge.read).not.toHaveBeenCalled();
  } else {
    expect(bridge.read).toHaveBeenCalledExactlyOnceWith(otherSource);
  }
});

it('keeps ordinary row activation in the modal and closes saved tabs without reading siblings', async () => {
  await openDockFiles([snapPath, otherSource]);
  const saved = container.querySelector<HTMLButtonElement>(tabLabel(1))!;
  await act(async () => saved.focus());
  await localKey(saved, 'End');
  expect(await localKey(document.activeElement as HTMLElement, 'Delete')).toBe(true);
  expect(document.activeElement).toBe(saved);
  expect(loadFileTabs()[0]?.paths).toEqual([snapPath]);
  expect(bridge.read).not.toHaveBeenCalled();
  await dockClick(dockCell(otherSource));
  expect(container.querySelector('.file-viewer-layer')).not.toBeNull();
  expect(container.querySelector(dockedSource)).toBeNull();
  expect(loadFileTabs()[0]?.paths).toEqual([snapPath, otherSource]);
  await dockClick('.file-keep-source');
  // The normal modal checks the displayed file's stat before handing off.
  expect(readCalls().map(([cmd]) => cmd)).toEqual(['list_workspace_tree', 'read_workspace_file', 'workspace_file_stat']);
  bridge.invoke.mockClear();
  const snapshot = container.querySelector(dockedSource);
  expect(snapshot).not.toBeNull();
  await activate(tabLabel(2), 'auxclick', { button: 1 });
  expect(container.querySelector(dockedSource)).toBe(snapshot);
  expect(loadFileTabs()[0]?.paths).toEqual([snapPath, otherSource]);
  expect(readCalls()).toEqual([]);
  act(() => {
    const label = container.querySelector<HTMLButtonElement>(tabLabel(2))!;
    const mouse = { button: 1, detail: 1, bubbles: true, cancelable: true };
    const pointer = { ...mouse, pointerType: 'mouse', pointerId: 1, isPrimary: true };
    label.dispatchEvent(new PointerEvent('pointerdown', { ...pointer, buttons: 4 }));
    label.dispatchEvent(new MouseEvent('mousedown', { ...mouse, buttons: 4 }));
    label.dispatchEvent(new PointerEvent('pointerup', pointer));
    label.dispatchEvent(new MouseEvent('mouseup', mouse));
  });
  await activate(tabLabel(2), 'auxclick', { button: 1 });
  expect(container.querySelector(dockedSource)).toBeNull();
  expect(container.querySelector('.dock-read-status')?.textContent).toContain('Show file tree');
  expect(loadFileTabs()[0]?.closed).toEqual([otherSource]);
  expect(readCalls()).toEqual([]);
});

it.each(['watch', 'switch', 'hidden', 'permission', 'close', 'panel'] as const)(
  'discards pending previews on %s without revealing stale text or adding tab history', async reason => {
    await openDockFiles([otherSource]);
    let finish!: (file: WorkspaceFileContent) => void;
    bridge.read.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    await activate(eye(snapPath));
    expect(container.querySelector('.dock-read-status')?.textContent).toContain('Reading');
    expect(container.querySelector('.dock-file-keep')).toBeNull();
    if (reason === 'watch') await changeSource(snapPath);
    if (reason === 'switch') await dockClick(tabLabel(1));
    if (reason === 'hidden') {
      const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
      try { await act(async () => { document.dispatchEvent(new Event('visibilitychange')); }); }
      finally { hidden.mockRestore(); }
    }
    if (reason === 'permission') {
      await act(async () => bridge.agent!({ payload: { type: 'permission_requested', request: {
        id: 'read', action: 'read', session_id: SESSION_ID, target: '/work/demo/private', description: 'Read a different file.',
      } } }));
      expect(container.querySelector('.permission-dialog')).not.toBeNull();
    }
    if (reason === 'close') await activate('.dock-file-tab[data-temporary] .dock-file-close');
    if (reason === 'panel') await dockClick('[data-dock-tab-button="inspector"]');
    await act(async () => finish({ ...source(snapPath), content: 'stale', size: 5, copy_ticket: snapshotTicket }));
    expect(container.textContent).not.toContain('stale');
    if (reason === 'switch') expect(container.querySelector('.source-snapshot-title')?.textContent).toContain(otherSource);
    else expect(container.querySelector(dockedSource)).toBeNull();
    expect(loadFileTabs()[0]?.paths).toEqual([otherSource]);
    expect(loadFileTabs()[0]?.closed).toEqual([]);
    expect(bridge.read).toHaveBeenCalledTimes(reason === 'switch' ? 2 : 1);
    expect(readCalls().filter(([name]) => name !== 'read_workspace_file').map(([name]) => name)).toEqual(['list_workspace_tree']);
  });

it('keeps preview failure private with only an explicit route to open the full viewer', async () => {
  await openDockFiles();
  bridge.read.mockRejectedValueOnce(new Error('/private/file'));
  await activate(eye(snapPath));
  expect(container.querySelector('.dock-read-status')?.textContent).toContain('could not be previewed');
  expect(container.textContent).not.toContain('/private/file');
  expect(loadFileTabs()).toEqual([]);
  expect(bridge.read).toHaveBeenCalledTimes(1);
  await dockClick('.dock-read-status button:last-child');
  expect(container.querySelector('.file-viewer-layer')).not.toBeNull();
  expect(bridge.read).toHaveBeenCalledTimes(2);
});

it('owns snapshot Find only inside the visible source or its active Files tab', async () => withSourceSearch(async () => {
  await displaySnapshot();
  const code = container.querySelector<HTMLElement>('.source-snapshot .file-viewer-code')!;
  const tab = container.querySelector<HTMLElement>('#dock-tab-files')!;
  const field = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
  const scroll = code.closest<HTMLElement>('.file-viewer-code-wrap')!;
  Object.defineProperty(scroll, 'clientHeight', { configurable: true, value: 124 });
  expect(await localKey(code, 'PageDown')).toBe(true);
  expect(scroll.scrollTop).toBe(100);
  await localKey(code, 'PageUp', { shiftKey: true });
  expect(scroll.scrollTop).toBe(100);
  expect(await localKey(code, 'PageUp')).toBe(true);
  expect(scroll.scrollTop).toBe(0);
  expect(await localKey(code, 'f', { ctrlKey: true, code: 'KeyF' })).toBe(true);
  const search = snapshotField();
  expect(search.getAttribute('aria-label')).toBe('Find in source snapshot');
  expect(document.activeElement).toBe(search);
  await localInput(search, 't');
  expect(snapshotStatus()).toBe('1 of 2');
  expect(container.querySelector('.source-snapshot [data-file-match="0"].is-current')).toBeTruthy();
  expect(await localKey(search, 'Enter')).toBe(true);
  expect(snapshotStatus()).toBe('2 of 2');
  await localKey(search, 'Enter', { shiftKey: true });
  expect(snapshotStatus()).toBe('1 of 2');
  tab.focus();
  expect(await localKey(tab, 'g', { ctrlKey: true, code: 'KeyG' })).toBe(true);
  expect(snapshotStatus()).toBe('2 of 2');
  field.focus();
  await localKey(field, 'f', { ctrlKey: true, code: 'KeyF' });
  const session = container.querySelector<HTMLInputElement>('.session-find-bar .find-input')!;
  expect(session).toBeTruthy();
  await localInput(session, 'Find it');
  expect(snapshotField().value).toBe('t');
  search.focus();
  await localKey(search, 'g', { ctrlKey: true, shiftKey: true, code: 'KeyG' });
  expect(snapshotStatus()).toBe('1 of 2');
  expect(session.value).toBe('Find it');
  await localKey(search, 'Escape', { isComposing: true });
  expect(snapshotField()).toBe(search);
  await localKey(search, 'Escape');
  expect(snapshotField()).toBeNull();
  expect(document.activeElement).toBe(code);
  expect(session.value).toBe('Find it');
  tab.focus();
  await localKey(tab, 'f', { ctrlKey: true, code: 'KeyF' });
  expect(document.activeElement).toBe(snapshotField());
  await localKey(snapshotField(), 'Escape');
  expect(document.activeElement).toBe(tab);
  expect(bridge.read).toHaveBeenCalledTimes(1);
  expect(bridge.invoke.mock.calls.some(([name]) => name === 'send_prompt' || name === 'stop_turn')).toBe(false);
}));

it('checks the current line, rejects invalid paste and IME, and keeps snapshot navigation read-only', async () =>
  withSourceSearch(async () => {
    await displaySnapshot();
    const button = '.source-snapshot [aria-label="Go to line"]';
    await activate(button);
    const field = container.querySelector<HTMLInputElement>('.source-line-jump input')!;
    expect(document.activeElement).toBe(field);
    await localInput(field, '4');
    expect(field.getAttribute('aria-invalid')).toBe('true');
    await localKey(field, 'Enter');
    expect(field.isConnected).toBe(true);
    const paste = new Event('paste', { bubbles: true, cancelable: true });
    Object.defineProperty(paste, 'clipboardData', { value: { getData: () => '1\n2' } });
    await act(async () => { field.dispatchEvent(paste); });
    expect(paste.defaultPrevented).toBe(true);
    expect(field.value).toBe('');
    await localInput(field, '3');
    for (const key of [{ ctrlKey: true }, { repeat: true }, { isComposing: true }, { keyCode: 229 }]) {
      await localKey(field, 'Enter', key);
      expect(field.isConnected).toBe(true);
    }
    await localKey(field, 'Enter');
    expect(field.isConnected).toBe(false);
    const row = container.querySelector('.source-snapshot [data-line="3"]')!;
    expect(row.hasAttribute('data-jump')).toBe(true);
    expect(row).toBe(document.activeElement);
    await activate(button);
    const again = container.querySelector<HTMLInputElement>('.source-line-jump input')!;
    await localKey(again, 'Escape');
    expect(document.activeElement).toBe(container.querySelector(button));
    expect(again.isConnected).toBe(false);
    expect(row.hasAttribute('data-jump')).toBe(true);
    expect(bridge.read).toHaveBeenCalledTimes(1);
    expect(container.querySelector('.composer-quote')).toBeNull();
  }));

it('discards snapshot search and any previous selection after focus leaves or the source expires', async () =>
  withSourceSearch(async () => {
    await displaySnapshot();
    const code = container.querySelector<HTMLElement>('.source-snapshot .file-viewer-code')!;
    const cell = code.querySelector('[data-line="2"] .file-viewer-text')!;
    const selection = document.getSelection()!;
    selection.selectAllChildren(cell);
    expect(selection.toString()).toBe('two');
    await localKey(code, 'f', { ctrlKey: true, code: 'KeyF' });
    await localInput(snapshotField(), 'two');
    const field = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
    field.focus();
    selection.removeAllRanges();
    snapshotField().focus();
    await localKey(snapshotField(), 'Escape');
    expect(selection.toString()).toBe('');
    await activate('.source-snapshot .file-find-toggle');
    const stale = snapshotField();
    await localInput(stale, 'private needle');
    await changeSource(snapPath);
    expect(stale.isConnected).toBe(false);
    await activate(link);
    await activate('.file-keep-source');
    expect(snapshotField()).toBeNull();
    await activate('.source-snapshot .file-find-toggle');
    expect(snapshotField().value).toBe('');
    expect(JSON.stringify(localStorage)).not.toContain('private needle');
    expect(bridge.read).toHaveBeenCalledTimes(2);
  }));

it('routes a live text wrap and a docked prose edit by reviewed filename without reopening either file', async () => {
  bridge.read.mockImplementation(async (path: string) => ({
    ...source(path), copy_ticket: snapshotTicket, extension: 'txt', language: null,
  }));
  await mount('[Notes](src/notes.txt#L2)');
  await activate(link);
  const live = container.querySelector<HTMLButtonElement>('.file-wrap-toggle')!;
  expect(live.getAttribute('aria-label')).toBe('Wrap prose lines');
  expect(live.getAttribute('aria-pressed')).toBe('true');
  const before = bridge.invoke.mock.calls.length;
  await activate('.file-wrap-toggle');
  expect(loadPreferences()).toMatchObject({ wrapProseLines: false, wrapFileLines: false, wrapCodeBlocks: false });
  await activate('.file-keep-source');
  await act(async () => { await vi.dynamicImportSettled(); });
  const kept = container.querySelector<HTMLElement>(dockedSource)!;
  expect(kept.querySelector('[aria-label="Wrap snapshot lines"]')?.getAttribute('aria-pressed')).toBe('false');
  await activate('[aria-label="Wrap snapshot lines"]');
  expect(kept.querySelector('.file-viewer-code.is-wrapped')).toBeTruthy();
  expect(live.isConnected).toBe(false);
  await act(async () => live.click());
  expect(loadPreferences()).toMatchObject({ wrapProseLines: true, wrapFileLines: false, wrapCodeBlocks: false });
  expect(bridge.read).toHaveBeenCalledTimes(1);
  expect(bridge.invoke.mock.calls.slice(before).some(([cmd]) =>
    /read_workspace|workspace_file|list_workspace_tree|send_prompt/.test(cmd))).toBe(false);
});

it('keeps a read-only source snapshot beside the draft and only reads the current file again on request', async () => {
  writeWorkspaceDockTab('review');
  await displaySnapshot(false);
  await activate('.file-keep-source', 'click', { ctrlKey: true });
  expect(container.querySelector(dockedSource)).toBeNull();
  expect(container.querySelector('.file-viewer-layer')).not.toBeNull();
  expect(container.querySelector('.file-wrap-toggle')?.getAttribute('aria-pressed')).toBe('false');
  await activate('.file-wrap-toggle');
  expect(container.querySelector('.file-viewer-code.is-wrapped')).toBeTruthy();
  const before = bridge.invoke.mock.calls.length;
  await activate('.file-keep-source');
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(container.querySelector('.file-viewer-layer')).toBeNull();
  const kept = container.querySelector<HTMLElement>(dockedSource)!;
  expect(kept.querySelector('.source-snapshot-title')?.textContent).toContain(snapPath);
  expect(kept.querySelector('[data-line="2"] .file-viewer-text')?.textContent).toBe('two');
  expect(document.activeElement).toBe(kept.querySelector('.file-viewer-code'));
  expect(kept.querySelector('.file-context-bar, .file-outline, button.file-viewer-ln, [data-source-editor]')).toBeNull();
  expect(container.querySelector('.composer-quote')).toBeNull();
  expect(bridge.invoke.mock.calls.slice(before).some(([cmd]) =>
    /read_workspace|workspace_file|list_workspace_tree|send_prompt/.test(cmd))).toBe(false);
  expect(bridge.read).toHaveBeenCalledTimes(1);
  expect(readWorkspaceDockTab()).toBe('review');
  expect(JSON.stringify(localStorage)).not.toContain(snapshotTicket);
  expect(JSON.stringify(localStorage)).not.toContain('one\\ntwo\\nthree');
  expect(kept.querySelector('.file-viewer-code.is-wrapped')).toBeTruthy();
  await activate('[aria-label="Wrap snapshot lines"]');
  expect(kept.querySelector('.file-viewer-code')?.classList.contains('is-wrapped')).toBe(false);
  await changeSource('elsewhere.rs');
  await changeSource(snapPath, '/other');
  expect(kept.isConnected).toBe(true);
  bridge.read.mockResolvedValueOnce({ ...source(snapPath), content: 'one\nsix\nthree\n' });
  await activate('[aria-label="Open current file"]');
  expect(kept.isConnected).toBe(false);
  expect(container.querySelector('.file-wrap-toggle')?.getAttribute('aria-pressed')).toBe('false');
  expect(bridge.read).toHaveBeenCalledTimes(2);
  expect(bridge.read).toHaveBeenLastCalledWith(snapPath);
  expect(readWorkspaceDockTab()).toBe('review');
  expect(container.querySelector('.file-viewer-layer [data-line="2"] .file-viewer-text')?.textContent).toBe('six');
  expect(container.querySelector('.file-keep-source')).toBeNull();
  expect(bridge.invoke.mock.calls.some(([name]) => name === 'list_workspace_tree')).toBe(false);
});

const openSnapshot = '.source-snapshot [aria-label="Open current file"]';

function visibleSnapshotRows() {
  const frame = container.querySelector<HTMLElement>('.file-viewer-code-wrap')!;
  frame.getBoundingClientRect = () => new DOMRect(0, 0, 420, 100);
  frame.querySelectorAll<HTMLElement>('.file-viewer-line').forEach((row, index) => {
    row.getBoundingClientRect = () => new DOMRect(0, index * 20, 420, 20);
  });
}

it.each(['live', 'kept', 'bytes', 'revision', 'unverified', 'partial', 'watch'])(
  'uses the visible Find position on a snapshot switch only for the exact read (%s)', async mode => withSourceSearch(async () => {
    const scheduled = mode === 'watch' ? await holdWatchDuring(() => displaySnapshot(false)) : undefined;
    if (!scheduled) await displaySnapshot(false);
    const findIt = async () => {
      await activate('.file-find-toggle');
      const field = container.querySelector<HTMLInputElement>('.file-find-bar .find-input')!;
      await localInput(field, 'ree');
      expect(container.querySelector('.file-viewer-code')?.getAttribute('data-source-cursor')).toBe('3');
    };
    visibleSnapshotRows();
    if (mode === 'live') await findIt();
    await activate('.file-keep-source');
    await act(async () => { await vi.dynamicImportSettled(); });
    visibleSnapshotRows();
    if (mode === 'live') {
      expect(linkedLabel()).toBe('Line 3, column 3 highlighted');
      expect(snapshotField()).toBeNull();
    } else await findIt();
    expect(bridge.read).toHaveBeenCalledTimes(1);
    let finish!: (file: WorkspaceFileContent) => void;
    bridge.read.mockReturnValueOnce(new Promise<WorkspaceFileContent>(resolve => { finish = resolve; }));
    await activate(openSnapshot);
    if (scheduled) await changeSource(snapPath);
    const fresh = source(snapPath);
    await act(async () => finish({
      ...fresh, content: mode === 'bytes' ? fresh.content.replace('one', 'six') : fresh.content,
      mtime_ms: mode === 'revision' ? 45 : fresh.mtime_ms,
      copy_ticket: mode === 'unverified' ? undefined : snapshotTicket, truncated: mode === 'partial',
    }));
    const same = mode === 'live' || mode === 'kept';
    expect(jumpedLine()).toBe(same ? '3' : '2');
    expect(container.querySelector('.file-viewer-code')?.getAttribute('data-source-column')).toBe(same ? '3' : null);
    expect(container.querySelector('.file-find-bar, .file-viewer-line[data-selected], .composer-quote, [data-source-editor]')).toBeNull();
    expect(bridge.read).toHaveBeenCalledTimes(2);
    expect(JSON.stringify(localStorage)).not.toContain(snapshotTicket);
    expect(bridge.invoke.mock.calls.some(([cmd]) => cmd === 'list_workspace_tree' || cmd === 'send_prompt')).toBe(false);
  }),
);

it.each(['#L2C2', '#L1-L3'])('keeps a visible source link %s through both surfaces without quoting it', async suffix =>
  withSourceSearch(async () => {
    bridge.read.mockImplementation(async (path: string) => ({ ...source(path), copy_ticket: snapshotTicket }));
    await mount('[Source](src/lines.rs' + suffix + ')');
    await activate(link);
    visibleSnapshotRows();
    const expected = suffix === '#L2C2' ? 'Line 2, column 2 highlighted' : 'Lines 1–3 highlighted';
    expect(linkedLabel()).toBe(expected);
    await activate('.file-keep-source');
    await act(async () => { await vi.dynamicImportSettled(); });
    visibleSnapshotRows();
    expect(linkedLabel()).toBe(expected);
    expect(document.activeElement).toBe(container.querySelector(dockedSource + ' .file-viewer-code'));
    await activate(openSnapshot);
    expect(linkedLabel()).toBe(expected);
    expect(container.querySelector('.file-viewer-line[data-selected], .composer-quote, [data-source-editor]')).toBeNull();
    expect(bridge.read).toHaveBeenCalledTimes(2);
  }),
);

function selectSnapshot(backwards = false, endOffset = 2) {
  const code = container.querySelector<HTMLElement>(dockedSource + ' .file-viewer-code')!;
  code.focus();
  const endpoint = (line: number) => document.createTreeWalker(
    code.querySelector('[data-line="' + line + '"] .file-viewer-text')!, NodeFilter.SHOW_TEXT,
  ).nextNode()!;
  const first = endpoint(1);
  const last = endpoint(3);
  const selection = document.getSelection()!;
  if (backwards) selection.setBaseAndExtent(last, endOffset, first, 1);
  else selection.setBaseAndExtent(first, 1, last, endOffset);
  return { code, first, last, selection };
}

it.each(['pointer', 'keyboard'])('opens a selected snapshot range passively after an exact reread via %s', async route => {
  await displaySnapshot();
  const { code, first, last, selection } = selectSnapshot(route === 'keyboard');
  if (route === 'keyboard') {
    const opener = container.querySelector<HTMLButtonElement>(openSnapshot)!;
    // WebKit can collapse a selection before the toolbar receives focus.
    opener.addEventListener('focus', () => selection.removeAllRanges(), { once: true });
    const tab = new KeyboardEvent('keydown', { key: 'Tab', shiftKey: true, bubbles: true, cancelable: true });
    await act(async () => { code.dispatchEvent(tab); });
    expect(tab.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(opener);
    expect(selection.anchorNode).toBe(last);
    expect(selection.focusNode).toBe(first);
  } else {
    expect((await activate(openSnapshot, 'mousedown')).defaultPrevented).toBe(true);
  }
  expect(bridge.read).toHaveBeenCalledTimes(1);
  await activate(openSnapshot);
  expect(bridge.read).toHaveBeenCalledTimes(2);
  expect(linkedRows()).toEqual(['1', '2', '3']);
  expect(linkedLabel()).toContain('Lines 1–3 highlighted');
  expect(document.activeElement).toBe(container.querySelector('[aria-label="Select line 1"]'));
  expect(container.querySelector('.file-viewer-line[data-selected], .composer-quote, [data-source-editor]')).toBeNull();
  expect(container.querySelector<HTMLButtonElement>('.file-context-bar > button')?.disabled).toBe(true);
});

it('ends the selected snapshot before a final line touched only at its start', async () => {
  await displaySnapshot();
  selectSnapshot(true, 0);
  await activate(openSnapshot);
  expect(linkedRows()).toEqual(['1', '2']);
  expect(bridge.read).toHaveBeenCalledTimes(2);
});

async function holdWatchDuring(open: () => Promise<void>) {
  // Hold just the watcher's debounce. Replacing the global timer can
  // strand a pending jsdom render and prevent later focus frames.
  const scheduled = new Map<number, { run: () => void; ms: number }>();
  let serial = 0;
  const create = workspaceWatch.createWorkspaceWatchScheduler;
  const watch = vi.spyOn(workspaceWatch, 'createWorkspaceWatchScheduler').mockImplementation(options => create({
    ...options,
    timers: {
      setTimeout(run, ms) {
        const id = ++serial;
        scheduled.set(id, { run, ms });
        return id;
      },
      clearTimeout(id) { scheduled.delete(id); },
    },
  }));
  try {
    await open();
    return scheduled;
  } finally {
    watch.mockRestore();
  }
}

it.each(['bytes', 'revision', 'unverified', 'truncated', 'watch', 'outside', 'ambiguous'])(
  'drops a snapshot selection on %s without retrying or attaching stale lines', async reason => {
    const scheduled = reason === 'watch' ? await holdWatchDuring(() => displaySnapshot()) : await displaySnapshot();
    const { first, last, selection } = selectSnapshot();
    if (reason === 'outside') {
      selection.setBaseAndExtent(first, 1, container.querySelector('.source-snapshot-title')!, 0);
    } else if (reason === 'ambiguous') {
      last.parentElement!.closest<HTMLElement>('[data-line]')!.dataset.line = '2';
    }
    let finish!: (file: WorkspaceFileContent) => void;
    bridge.read.mockReturnValueOnce(new Promise<WorkspaceFileContent>(resolve => { finish = resolve; }));
    await activate(openSnapshot);
    if (scheduled) {
      await changeSource(snapPath);
      expect([...scheduled.values()].some(timer => timer.ms === workspaceWatch.FILE_VIEWER_WATCH_DEBOUNCE_MS)).toBe(true);
    }
    const file = source(snapPath);
    await act(async () => finish({
      ...file,
      content: reason === 'bytes' ? 'one\nsix\nthree\n' : file.content,
      copy_ticket: reason === 'unverified' ? undefined : snapshotTicket,
      truncated: reason === 'truncated',
      mtime_ms: reason === 'revision' ? 13 : file.mtime_ms,
    }));
    expect(container.querySelector('.file-viewer-panel .file-viewer-code')).toBeTruthy();
    expect(linkedRows()).toEqual([]);
    expect(container.querySelector('.file-viewer-line[data-selected], .composer-quote, [data-source-editor]')).toBeNull();
    expect(bridge.read).toHaveBeenCalledTimes(2);
    expect(bridge.invoke.mock.calls.some(([name]) => name === 'list_workspace_tree' || name === 'send_prompt')).toBe(false);
  },
);

it.each(['before', 'after'])(
  'keeps a watcher refresh that finishes %s a pending snapshot read without restoring stale lines', async order => {
    const scheduled = await holdWatchDuring(() => displaySnapshot());
    selectSnapshot();
    let finish!: (file: WorkspaceFileContent) => void;
    bridge.read.mockReturnValueOnce(new Promise<WorkspaceFileContent>(resolve => { finish = resolve; }));
    await activate(openSnapshot);
    await changeSource(snapPath);
    expect(bridge.read).toHaveBeenCalledTimes(2);
    const original = { ...source(snapPath), copy_ticket: snapshotTicket };
    const firstRead = () => act(async () => finish(original));
    if (order === 'after') {
      await firstRead();
      expect(linkedRows()).toEqual([]);
      expect(bridge.read).toHaveBeenCalledTimes(2);
    }
    // An independent, debounced auto-refresh is allowed to read again.
    // Even a replacement with identical size and mtime must win.
    bridge.read.mockResolvedValueOnce({ ...original, content: 'one\nsix\nthree\n' });
    await act(async () => {
      for (const [id, timer] of [...scheduled]) {
        if (timer.ms === workspaceWatch.FILE_VIEWER_WATCH_DEBOUNCE_MS && scheduled.delete(id)) timer.run();
      }
    });
    const assertFresh = () => {
      const code = container.querySelector('.file-viewer-panel .file-viewer-code');
      expect(code?.textContent).toContain('six');
      expect(code?.textContent).not.toContain('two');
      expect(linkedRows()).toEqual([]);
      expect(container.querySelector('.file-viewer-line[data-selected], .composer-quote, [data-source-editor]')).toBeNull();
      expect(bridge.read).toHaveBeenCalledTimes(3);
      expect(bridge.invoke.mock.calls.some(([name]) => name === 'list_workspace_tree' || name === 'send_prompt')).toBe(false);
    };
    assertFresh();
    if (order === 'before') {
      await firstRead();
      assertFresh();
    }
  },
);

it.each(['watch', 'permission', 'hidden', 'tab'])(
  'revokes an approved source snapshot on %s without falling back to a file listing', async reason => {
    await displaySnapshot();
    const old = container.querySelector<HTMLButtonElement>('[aria-label="Open current file"]')!;
    if (reason === 'watch') await changeSource(snapPath);
    else if (reason === 'permission') {
      await act(async () => bridge.agent!({ payload: { type: 'permission_requested', request: {
        id: 'read', action: 'read', session_id: SESSION_ID,
        target: '/work/demo/private', description: 'Read a different file.',
      } } }));
      expect(container.querySelector('.permission-dialog')).not.toBeNull();
    } else if (reason === 'tab') {
      await activate('[data-dock-tab-button="inspector"]');
      expect(container.querySelector('#dock-panel-inspector[hidden]')).toBeNull();
    } else {
      const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
      try { await act(async () => { document.dispatchEvent(new Event('visibilitychange')); }); }
      finally { hidden.mockRestore(); }
      await act(async () => { document.dispatchEvent(new Event('visibilitychange')); });
    }
    await act(async () => { await vi.dynamicImportSettled(); old.click(); });
    expect(old.isConnected).toBe(false);
    expect(container.querySelector(dockedSource)).toBeNull();
    expect(bridge.read).toHaveBeenCalledTimes(1);
    expect(bridge.invoke.mock.calls.some(([name]) => name === 'list_workspace_tree' || name === 'send_prompt')).toBe(false);
  });

it('blocks snapshot handoff after a filesystem event even before the modal has reconciled its stat', async () => {
  await displaySnapshot(false);
  await changeSource(snapPath);
  await activate('.file-keep-source');
  expect(container.querySelector(dockedSource)).toBeNull();
  expect(container.querySelector('.file-viewer-layer')).not.toBeNull();
});

it('rejects a snapshot request when the file changed during its read, then permits a fresh modal read', async () => {
  const valid = () => ({ ...source(snapPath), copy_ticket: snapshotTicket });
  let resolve!: (file: WorkspaceFileContent) => void;
  bridge.read.mockImplementationOnce(() => new Promise<WorkspaceFileContent>(done => { resolve = done; }));
  const scheduled = await holdWatchDuring(() => mount('[Source](src/lines.rs)'));
  await activate(link);
  await changeSource(snapPath);
  expect([...scheduled.values()].some(timer => timer.ms === workspaceWatch.FILE_VIEWER_WATCH_DEBOUNCE_MS)).toBe(true);
  await act(async () => resolve(valid()));
  await activate('.file-keep-source');
  expect(container.querySelector(dockedSource)).toBeNull();
  expect(bridge.read).toHaveBeenCalledTimes(1);
  bridge.read.mockResolvedValueOnce(valid());
  await activate('[data-refresh-file]');
  // Deliver any still-pending notification after the fresh read.
  await act(async () => {
    for (const [id, timer] of [...scheduled]) {
      if (timer.ms <= workspaceWatch.FILE_VIEWER_WATCH_DEBOUNCE_MS && scheduled.delete(id)) timer.run();
    }
  });
  expect(bridge.read).toHaveBeenCalledTimes(2);
  await activate('.file-keep-source');
  expect(container.querySelector(dockedSource)).toBeTruthy();
  expect(bridge.read).toHaveBeenCalledTimes(2);
});

it('preserves only the explicitly reviewed visible duplicate while refining loaded symbols', async () => {
  const normal = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation((name, args) => name === 'workspace_file_symbols'
    ? Promise.resolve({
      symbols: ['Tile', 'other', 'Tile'].map((name, i) => ({
        name, line: i + 1, column: 1, end_line: i + 1, depth: 0, kind: 'method',
      })),
      truncated: false,
    }) : normal(name, args));
  bridge.read.mockImplementation(async (name: string) => ({ ...source(name), outline_ticket: snapshotTicket }));
  await mount('[Source](src/lines.rs)');
  await activate(link);
  await activate('.file-outline-toggle');
  const lookups = () => bridge.invoke.mock.calls.filter(([name]) => name === 'workspace_file_symbols');
  expect(lookups()).toHaveLength(0);
  await activate('.file-outline button.button');
  const input = container.querySelector<HTMLInputElement>('.file-outline input')!;
  const chosen = '.file-outline [role=option][aria-selected=true]';
  await localKey(input, 'End');
  const previous = container.querySelector<HTMLElement>(chosen)!;
  previous.getBoundingClientRect = () => new DOMRect(0, 250, 180, 30);
  await localInput(input, 'tile');
  expect(input.hasAttribute('aria-activedescendant')).toBe(false);
  await localKey(input, 'Enter');
  expect(document.activeElement).toBe(input);
  await localInput(input, '');
  await localKey(input, 'End');
  await activate(chosen, 'pointerdown', { detail: 1 });
  await localInput(input, 'tile');
  await activate(chosen, 'click', { detail: 1 });
  expect(document.activeElement).toBe(input);
  expect(container.querySelector(chosen)?.textContent).toContain('3:1');
  await localKey(input, 'Enter');
  expect(document.activeElement?.getAttribute('aria-label')).toBe('Select line 3');
  expect(lookups()).toHaveLength(1);
  expect(bridge.read).toHaveBeenCalledOnce();
  expect(container.querySelector('.composer-quote, [data-source-editor]')).toBeNull();
});

it.each(['lookup', 'outline'])('keeps keyboard ownership on a delayed refresh of a focused %s', async kind => {
  const focused = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  try {
    const timers = await holdWatchDuring(() => displaySnapshot(false));
    const tab = container.querySelector<HTMLElement>('.file-tabs [aria-selected=true]')!;
    const close = container.querySelector<HTMLElement>('.file-viewer-close')!;
    await activate(kind === 'lookup' ? '.file-definition-toggle' : '.file-outline-toggle');
    const owner = document.activeElement;
    expect(container.querySelector('.file-outline')?.contains(owner)).toBe(true);
    await changeSource('src/different.rs');
    expect(document.activeElement).toBe(owner);
    let finish!: (file: WorkspaceFileContent) => void;
    bridge.read.mockReturnValueOnce(new Promise<WorkspaceFileContent>(resolve => { finish = resolve; }));
    await changeSource(snapPath);
    const pending = [...timers.values()].filter(timer => timer.ms === workspaceWatch.FILE_VIEWER_WATCH_DEBOUNCE_MS);
    expect(pending).toHaveLength(1);
    await act(async () => pending[0]!.run());
    expect(bridge.read).toHaveBeenCalledTimes(2);
    expect(container.querySelector('.file-outline')).toBeNull();
    expect(document.activeElement).toBe(tab);
    await act(async () => close.focus());
    await act(async () => finish({ ...source(snapPath), content: 'one\nsix\nthree\n', mtime_ms: 13 }));
    expect(container.querySelector('.file-viewer-code')?.textContent).toContain('six');
    expect(document.activeElement).toBe(close);
    expect(bridge.invoke.mock.calls.some(([name]) =>
      name === 'workspace_file_symbols' || name === 'workspace_file_definitions')).toBe(false);
  } finally {
    focused.mockRestore();
  }
});

it.each([false, true])('reaches File symbols from the viewer strip or source (reverse %s)', async reverse => {
  bridge.read.mockImplementation(async (name: string) => ({ ...source(name), outline_ticket: snapshotTicket }));
  await mount('[Source](src/lines.rs#L2)');
  await activate(link);
  const get = (selector: string) => container.querySelector<HTMLElement>('.file-viewer-panel ' + selector)!;
  const outline = get('.file-outline-toggle');
  const layout = vi.spyOn(HTMLElement.prototype, 'offsetParent', 'get').mockReturnValue(container);
  try {
    const start = get(reverse ? '.file-viewer-code' : '.file-tab-label[aria-selected=true]');
    start.focus();
    const steps = new Set<Element>();
    while (document.activeElement !== outline) {
      const active = document.activeElement as HTMLElement;
      expect(steps.has(active)).toBe(false);
      steps.add(active);
      expect(await localKey(active, 'Tab', { shiftKey: reverse })).toBe(true);
    }
    expect(steps.has(get(reverse ? '.file-viewer-close' : '[aria-label="Go to line"]'))).toBe(true);
    await activate('.file-outline-toggle');
    expect(document.activeElement).toBe(get('.file-outline button.button'));
    expect(await localKey(document.activeElement as HTMLElement, 'Escape')).toBe(true);
    expect(document.activeElement).toBe(outline);
    expect(bridge.invoke.mock.calls.some(([name]) => name === 'workspace_file_symbols')).toBe(false);
    expect(bridge.read).toHaveBeenCalledTimes(1);
  } finally {
    layout.mockRestore();
  }
});

it('keeps a stopped outline lookup idle until the next explicit Load activation', async () => {
  const normal = bridge.invoke.getMockImplementation()!;
  let stopped = true;
  bridge.invoke.mockImplementation((name, args) => name !== 'workspace_file_symbols' ? normal(name, args)
    : stopped ? Promise.reject('The configured language server is unavailable.')
      : Promise.resolve({ symbols: [], truncated: false }));
  bridge.read.mockImplementation(async (name: string) => ({ ...source(name), outline_ticket: snapshotTicket }));
  await mount('[Source](src/lines.rs)');
  await activate(link);
  await activate('.file-outline-toggle');
  const load = '.file-outline button.button';
  const calls = () => bridge.invoke.mock.calls.filter(([name]) => name === 'workspace_file_symbols');
  await activate(load, 'click', { detail: 1 });
  expect(calls()).toHaveLength(1);
  const retry = container.querySelector<HTMLElement>(load)!;
  expect(document.activeElement).toBe(retry);
  expect(await localKey(retry, 'Enter', { shiftKey: true })).toBe(true);
  expect(await localKey(retry, ' ', { isComposing: true })).toBe(true);
  await activate(load, 'click', { detail: 2 });
  expect((await activate(load, 'mousedown', { detail: 1, altKey: true })).defaultPrevented).toBe(true);
  await activate(load, 'click', { detail: 1, altKey: true });
  expect(calls()).toHaveLength(1);
  expect(container.querySelector('.file-outline [role=alert]')).toBeTruthy();
  stopped = false;
  await activate(load, 'click', { detail: 0 });
  expect(calls()).toHaveLength(2);
  expect(container.querySelector('.file-outline [role=status]')?.textContent).toBe('No symbols returned.');
});

it('does not jump to a recycled or scrolled-out symbol and re-enters at the visible edge without reloading', async () => {
  const normal = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation((name, args) => name === 'workspace_file_symbols'
    ? Promise.resolve({
      symbols: ['one', 'two', 'three'].map((name, i) => ({
        name, line: i + 1, column: 1, end_line: i + 1, depth: 0, kind: 'method',
      })),
      truncated: false,
    }) : normal(name, args));
  bridge.read.mockImplementation(async (name: string) => ({ ...source(name), outline_ticket: snapshotTicket }));
  await mount('[Source](src/lines.rs)');
  await activate(link);
  await activate('.file-outline-toggle');
  const lookups = () => bridge.invoke.mock.calls.filter(([name]) => name === 'workspace_file_symbols');
  expect(lookups()).toHaveLength(0);
  await activate('.file-outline button.button');
  const input = container.querySelector<HTMLInputElement>('.file-outline input')!;
  const change = (value: string) => act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
  const key = (key: string) => act(() => { input.dispatchEvent(new KeyboardEvent('keydown', {
    bubbles: true, cancelable: true, key,
  })); });
  const option = '.file-outline [role="option"]';
  await activate(option, 'pointerdown', { detail: 1 });
  change('three');
  expect(container.querySelectorAll(option)).toHaveLength(1);
  expect(container.querySelector(option)?.textContent).toContain('three');
  await activate(option, 'click', { detail: 1 });
  expect(document.activeElement).toBe(input);
  change('');
  const outline = container.querySelector<HTMLElement>('.file-outline')!;
  const list = outline.querySelector<HTMLElement>('[role="listbox"]')!;
  const rows = Array.from(outline.querySelectorAll<HTMLElement>('[role="option"]'));
  for (const el of [outline, list]) el.getBoundingClientRect = () => new DOMRect(0, 30, 180, 60);
  rows.forEach((el, i) => { el.getBoundingClientRect = () => new DOMRect(0, i * 30, 180, 30); });
  expect(input.getAttribute('aria-activedescendant')).toBe(rows[0].id);
  key('Enter');
  expect(input.hasAttribute('aria-activedescendant')).toBe(false);
  expect(document.activeElement).toBe(input);
  key('ArrowUp');
  expect(input.getAttribute('aria-activedescendant')).toBe(rows[2].id);
  key('Enter');
  expect(document.activeElement?.getAttribute('aria-label')).toBe('Select line 3');
  expect(lookups()).toHaveLength(1);
  expect(bridge.read).toHaveBeenCalledTimes(1);
});

it.each(['allow', 'deny', 'unrelated'])(
  'keeps an idle viewer lookup alive only for its own read approval (%s)', async mode => {
    const ticket = '33333333-3333-4333-8333-333333333333';
    const path = 'src/lines.rs';
    const request = {
      id: 'outline-read', action: 'read', session_id: SESSION_ID,
      target: '/work/demo/' + (mode === 'unrelated' ? 'other.rs' : path),
      description: 'Send the displayed source to its configured local language server to list symbols.',
    } as const;
    const decision = mode === 'allow' ? 'allow' : 'deny';
    let complete!: () => void;
    let acknowledge!: () => void;
    const normal = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation((name, args) => {
      if (name === 'workspace_file_symbols') return new Promise((resolve, reject) => {
        complete = () => mode === 'deny'
          ? reject('Reading this file for a symbol lookup was not approved.')
          : resolve({ symbols: [{ name: 'three', line: 3, column: 1, end_line: 3, depth: 0, kind: 'method' }], truncated: false });
      });
      if (name === 'cancel_workspace_file_symbols') return Promise.resolve();
      if (name === 'reply_permission') return new Promise(resolve => {
        acknowledge = () => {
          bridge.agent?.({ payload: { type: 'permission_resolved', request_id: request.id, decision } });
          resolve(true);
        };
      });
      return normal(name, args);
    });
    bridge.read.mockImplementation(async (name: string) => ({ ...source(name), outline_ticket: ticket }));
    const lookups = () => bridge.invoke.mock.calls.filter(([name]) => name === 'workspace_file_symbols');
    const cancels = () => bridge.invoke.mock.calls.filter(([name]) => name === 'cancel_workspace_file_symbols');
    const replies = () => bridge.invoke.mock.calls.filter(([name]) => name === 'reply_permission');
    await mount('[Source](src/lines.rs)');
    await activate(link);
    expect(lookups()).toHaveLength(0);
    await activate('.file-outline-toggle');
    expect(lookups()).toHaveLength(0);
    expect(container.querySelector('.file-outline')?.textContent).toContain('local language server');
    await activate('.file-outline button.button');
    expect(lookups()).toEqual([['workspace_file_symbols', {
      path, expectedWorkspace: '/work/demo', ticket, request: { consumer: expect.any(String), sequence: 1 },
    }]]);
    await act(async () => bridge.agent?.({ payload: { type: 'permission_requested', request } }));
    expect(container.querySelector('.permission-dialog')).not.toBeNull();
    expect(container.querySelector('.file-viewer-layer[inert]')).not.toBeNull();
    expect(replies()).toHaveLength(0);
    if (mode === 'unrelated') {
      expect(cancels()).toEqual([['cancel_workspace_file_symbols', { request: lookups()[0]![1].request }]]);
    } else expect(cancels()).toHaveLength(0);
    await activate('[data-decision="' + decision + '"]');
    expect(replies()).toEqual([['reply_permission', { requestId: request.id, decision }]]);
    // The native reply may settle before permission_resolved reaches React.
    await act(async () => complete());
    expect(container.querySelector('.file-outline [role="option"]')).toBeNull();
    await act(async () => acknowledge());
    expect(container.querySelector('.permission-dialog')).toBeNull();
    expect(container.querySelector('.file-viewer-layer')?.contains(document.activeElement)).toBe(true);
    if (mode === 'allow') {
      expect(document.activeElement?.getAttribute('aria-label')).toBe('Filter file symbols');
      await activate('.file-outline [role="option"]');
      expect(document.activeElement?.getAttribute('aria-label')).toBe('Select line 3');
      expect(container.querySelector('[data-selected].file-viewer-line')).toBeNull();
    } else if (mode === 'deny') {
      expect(container.querySelector('.file-outline [role="alert"]')?.textContent).toContain('not approved');
    } else expect(container.querySelector('.file-outline')).toBeNull();
    expect(bridge.read).toHaveBeenCalledExactlyOnceWith(path);
    expect(lookups()).toHaveLength(1);
    expect(cancels()).toHaveLength(mode === 'unrelated' ? 1 : 0);
    expect(JSON.stringify(localStorage)).not.toContain(ticket);
    expect(bridge.invoke.mock.calls.some(([cmd]) => cmd === 'send_prompt')).toBe(false);
  },
);

it.each(['definition', 'implementation', 'references', 'switch'])(
  'keeps the reviewed position keyboard accessible after a stopped language server (%s)', async mode => {
    const kind = mode === 'switch' ? 'definition' : mode;
    const command = kind === 'definition' ? 'workspace_file_definitions' : 'workspace_file_locations';
    const location = { id: '55555555-5555-4555-8555-555555555555', path: 'src/b.rs', line: 3, column: 2 };
    const original = bridge.invoke.getMockImplementation()!;
    let attempts = 0;
    bridge.invoke.mockImplementation((name, args) => {
      if (name === command) return ++attempts === 1
        ? Promise.reject('The configured language server is unavailable.')
        : Promise.resolve({ locations: [location], truncated: false });
      return original(name, args);
    });
    bridge.read.mockImplementation(async path => ({ ...source(path), outline_ticket: snapshotTicket }));
    await mount('[Second](src/b.rs) [Source](src/sample.rs:2:2)');
    await activate(link);
    await activate('.file-viewer-close');
    await activate(link + '[data-reply-link^="src/sample.rs:"]');
    const row = container.querySelector<HTMLButtonElement>('[data-line="2"] button')!;
    expect(document.activeElement).toBe(row);
    expect(await localKey(row, 'F12', { ctrlKey: kind === 'implementation', shiftKey: kind === 'references' })).toBe(true);
    const input = container.querySelector<HTMLInputElement>('.file-definition-input input')!;
    const find = container.querySelector<HTMLButtonElement>('.file-definition-input button')!;
    expect(document.activeElement).toBe(input);
    expect(input.value).toBe('2:2');
    expect(await localKey(input, 'Tab')).toBe(true);
    expect(document.activeElement).toBe(find);
    expect(await localKey(find, 'Tab', { shiftKey: true })).toBe(true);
    expect(document.activeElement).toBe(input);
    expect(attempts).toBe(0);
    expect(await localKey(input, 'Tab')).toBe(true);
    await activate('.file-definition-input button');
    expect(container.querySelector('.file-definition [role=alert]')).not.toBeNull();
    expect(document.activeElement).toBe(input);
    expect(input.value).toBe('2:2');
    expect(await localKey(input, 'Tab')).toBe(true);
    expect(document.activeElement).toBe(find);
    expect(await localKey(find, 'Enter', { repeat: true })).toBe(true);
    expect(attempts).toBe(1);
    if (mode === 'switch') {
      expect(await localKey(find, 'Tab', { ctrlKey: true })).toBe(true);
      expect(document.activeElement).toBe(container.querySelector(sourceTabB));
      expect(container.querySelector('.file-definition')).toBeNull();
      expect(attempts).toBe(1);
    } else {
      await activate('.file-definition-input button');
      expect(attempts).toBe(2);
      expect(document.activeElement).toBe(container.querySelector('.file-definition [role=option]'));
      expect(container.querySelector('.file-definition [role=alert]')).toBeNull();
    }
    expect(bridge.invoke.mock.calls.some(([name]) => name === 'open_workspace_definition')).toBe(false);
    expect(bridge.read).toHaveBeenCalledTimes(mode === 'switch' ? 3 : 2);
  },
);

const locationBack = '[aria-label="Previous source location"]';
const locationForward = '[aria-label="Next source location"]';
const jumpedLine = () => container.querySelector('[data-jump]')?.getAttribute('data-line');
const locationButton = (selector: string) => container.querySelector<HTMLButtonElement>(selector)!;

// Travel verifies the fresh read before mounting the destination reader.
// Drain both digest stages without assuming how long Web Crypto will take.
async function settleSourceTravel(action: () => Promise<unknown>) {
  const digest = vi.spyOn(crypto.subtle, 'digest');
  try {
    await action();
    let done = 0;
    while (done < digest.mock.results.length) {
      const waiting = digest.mock.results.slice(done);
      done += waiting.length;
      await act(async () => { await Promise.all(waiting.map(result => result.value)); });
    }
  } finally {
    digest.mockRestore();
  }
}

async function goSourceLine(line: number) {
  await activate('.file-viewer-panel [aria-label="Go to line"]');
  const field = container.querySelector<HTMLInputElement>('.source-line-jump input')!;
  await localInput(field, String(line));
  await localKey(field, 'Enter');
  expect(jumpedLine()).toBe(String(line));
}

async function followSourceDefinition() {
  const read = (path: string) => ({ ...source(path), copy_ticket: snapshotTicket, outline_ticket: snapshotTicket });
  const destination = { id: '55555555-5555-4555-8555-555555555555', path: 'src/b.rs', line: 3, column: 2 };
  const normal = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation((name, args) => {
    if (name === 'workspace_file_definitions') return Promise.resolve({ locations: [destination], truncated: false });
    if (name === 'open_workspace_definition') return Promise.resolve({
      file: read(destination.path), line: destination.line, column: destination.column,
    });
    return normal(name, args);
  });
  bridge.read.mockImplementation(async (path: string) => read(path));
  await mount('[Source](src/sample.rs#L2)');
  vi.stubGlobal('__TAURI_INTERNALS__', { metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } } });
  await settleSourceTravel(() => activate(link));
  await activate('.file-definition-toggle');
  await activate('.file-definition .button-primary');
  expect(container.querySelector(locationBack)).toBeNull();
  await settleSourceTravel(() => activate('.file-definition [role=option]'));
  expect(jumpedLine()).toBe('3');
  expect(locationButton(locationBack).disabled).toBe(false);
  expect(locationButton(locationForward).disabled).toBe(true);
}

it('replays a source location through the scoped reader, leaving the composer and file strip intact', async () => {
  await followSourceDefinition();
  await settleSourceTravel(() => activate(locationBack));
  expect(jumpedLine()).toBe('2');
  expect(document.activeElement).toBe(container.querySelector('[data-line="2"] button'));
  expect(locationButton(locationBack).disabled).toBe(true);
  await settleSourceTravel(() => activate(locationForward));
  expect(jumpedLine()).toBe('3');
  expect(document.activeElement).toBe(container.querySelector('[data-line="3"] button'));
  const reads = bridge.invoke.mock.calls.filter(([name]) => name === 'read_workspace_file');
  expect(reads.slice(-2).map(([, args]) => args)).toEqual([
    { path: 'src/sample.rs', viewerWorkspace: '/work/demo' },
    { path: 'src/b.rs', viewerWorkspace: '/work/demo' },
  ]);
  expect(bridge.invoke.mock.calls.filter(([name]) => name === 'open_workspace_definition')).toHaveLength(1);
  expect(container.querySelectorAll('.file-tab-label')).toHaveLength(2);
  expect(container.querySelector('.composer-quote, [data-source-editor]')).toBeNull();
  expect(JSON.stringify(localStorage)).not.toContain(snapshotTicket);
  await activate('[aria-label="Close file src/sample.rs"]');
  expect(container.querySelector('.file-viewer-locations')).toBeNull();
  await activate('.file-viewer-close');
  await settleSourceTravel(() => activate(link));
  expect(container.querySelector('.file-viewer-locations')).toBeNull();
});

it.each(['back', 'forward'])('keeps the surviving %s control when the middle source tab closes', async direction => {
  await followSourceDefinition();
  const third = { id: '66666666-6666-4666-8666-666666666666', path: 'src/c.rs', line: 1, column: 2 };
  const prior = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation((name, args) => {
    if (name === 'workspace_file_definitions') return Promise.resolve({ locations: [third], truncated: false });
    if (name === 'open_workspace_definition') return Promise.resolve({
      file: { ...source(third.path), copy_ticket: snapshotTicket, outline_ticket: snapshotTicket },
      line: third.line, column: third.column,
    });
    return prior(name, args);
  });
  await activate('.file-definition-toggle');
  await activate('.file-definition .button-primary');
  await settleSourceTravel(() => activate('.file-definition [role=option]'));
  expect(jumpedLine()).toBe('1');
  const back = direction === 'back';
  if (back) {
    const middle = locationButton(sourceTabB);
    middle.focus();
    expect(await localKey(middle, 'Delete')).toBe(true);
  } else {
    await settleSourceTravel(() => activate(locationBack));
    await settleSourceTravel(() => activate(locationBack));
    await activate('[aria-label="Close file src/b.rs"]');
  }
  const active = back ? locationBack : locationForward;
  const inactive = back ? locationForward : locationBack;
  expect(container.querySelector(sourceTabB)).toBeNull();
  expect(jumpedLine()).toBe(back ? '1' : '2');
  expect(bridge.read).toHaveBeenCalledTimes(back ? 1 : 3);
  expect(locationButton(active)?.disabled).toBe(false);
  expect(locationButton(inactive).disabled).toBe(true);
  await settleSourceTravel(() => activate(active));
  expect(jumpedLine()).toBe(back ? '2' : '1');
  expect(bridge.read).toHaveBeenCalledTimes(back ? 2 : 4);
  expect(bridge.read).toHaveBeenLastCalledWith(back ? 'src/sample.rs' : third.path);
  expect(locationButton(inactive).disabled).toBe(false);
  expect(locationButton(active).disabled).toBe(true);
  expect(container.querySelector(sourceTabB)).toBeNull();
});

it('returns to a linked source range, then branches without reading or changing saved tab state', async () => {
  await linkedSourceTabs();
  const reads = bridge.read.mock.calls.length;
  const saved = localStorage.getItem(FILE_TABS_KEY);
  await goSourceLine(1);
  await goSourceLine(3);
  await settleSourceTravel(() => activate(locationBack));
  expect(jumpedLine()).toBe('1');
  await settleSourceTravel(() => activate(locationBack));
  expect(linkedRows()).toEqual(['2', '3']);
  await settleSourceTravel(() => activate(locationForward));
  expect(jumpedLine()).toBe('1');
  await goSourceLine(2);
  expect(locationButton(locationForward).disabled).toBe(true);
  expect(bridge.read).toHaveBeenCalledTimes(reads);
  expect(localStorage.getItem(FILE_TABS_KEY)).toBe(saved);
});

it.each(['denied', 'changed', 'timestamp', 'wrong file'])(
  'rejects a failed source return (%s), then permits a fresh retry', async reason => {
    await followSourceDefinition();
    const previous = locationButton(locationBack);
    if (reason === 'denied') bridge.read.mockRejectedValueOnce(new Error('PRIVATE host path'));
    else {
      const next = { ...source(reason === 'wrong file' ? 'src/other.rs' : 'src/sample.rs'), copy_ticket: snapshotTicket };
      if (reason === 'timestamp') next.mtime_ms++;
      if (reason === 'changed') next.content = 'one\nsix\nthree\n';
      bridge.read.mockResolvedValueOnce(next);
    }
    await settleSourceTravel(() => activate(locationBack));
    expect(jumpedLine()).toBe('3');
    expect(container.querySelector(sourceTabB)?.getAttribute('aria-selected')).toBe('true');
    expect(document.activeElement).toBe(previous);
    expect(previous.disabled).toBe(false);
    expect(container.textContent).not.toContain('PRIVATE host path');
    expect(bridge.read).toHaveBeenCalledTimes(2);
    await settleSourceTravel(() => activate(locationBack));
    expect(jumpedLine()).toBe('2');
    expect(bridge.read).toHaveBeenCalledTimes(3);
  },
);

it.each(['escape', 'blur', 'move', 'watch', 'switch back', 'dismiss'])(
  'cancels a pending source return on %s, rejecting repeated activation and the late arrival', async reason => {
    await followSourceDefinition();
    let release!: (file: WorkspaceFileContent) => void;
    bridge.read.mockReturnValueOnce(new Promise(resolve => { release = resolve; }));
    await activate(locationBack);
    const button = locationButton(locationBack);
    expect(button.getAttribute('aria-busy')).toBe('true');
    const press = new MouseEvent('mousedown', { bubbles: true, cancelable: true, detail: 1 });
    await act(async () => { button.dispatchEvent(press); });
    expect(press.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(button);
    expect(await localKey(button, 'Enter', { repeat: true })).toBe(true);
    await activate(locationBack);
    expect(bridge.read).toHaveBeenCalledTimes(2);
    if (reason === 'escape') expect(await localKey(button, 'Escape')).toBe(true);
    if (reason === 'blur') await act(async () => { window.dispatchEvent(new Event('blur')); });
    if (reason === 'move') await act(async () => locationButton('.file-viewer-close').focus());
    if (reason === 'watch') await changeSource('src/sample.rs');
    if (reason === 'switch back') {
      await settleSourceTravel(() => activate(sourceTabA));
      await settleSourceTravel(() => activate(sourceTabB));
    }
    if (reason === 'dismiss') await activate('.file-viewer-close');
    const active = document.activeElement;
    await settleSourceTravel(() => act(async () => release({ ...source('src/sample.rs'), copy_ticket: snapshotTicket })));
    expect(document.activeElement).toBe(active);
    if (reason === 'dismiss') expect(container.querySelector('.file-viewer-panel')).toBeNull();
    else {
      expect(container.querySelector(sourceTabB)?.getAttribute('aria-selected')).toBe('true');
      if (reason !== 'switch back') expect(jumpedLine()).toBe('3');
    }
    expect(bridge.read).toHaveBeenCalledTimes(reason === 'switch back' ? 4 : 2);
  },
);

it('does not allow a source return to discard a dirty source comment', async () => {
  await followSourceDefinition();
  await activate('[data-line="2"] button');
  await activate('[data-source-focus=new]');
  const editor = container.querySelector<HTMLTextAreaElement>(sourceEditor)!;
  typeDraft(editor, commentText);
  editor.focus();
  editor.setSelectionRange(1, 5, 'backward');
  expect(locationButton(locationBack).disabled).toBe(true);
  await activate(locationBack);
  expect(bridge.read).toHaveBeenCalledTimes(1);
  expect(document.activeElement).toBe(editor);
  expect(editor.value).toBe(commentText);
  expect([editor.selectionStart, editor.selectionEnd, editor.selectionDirection]).toEqual([1, 5, 'backward']);
});

it.each(['unchanged', 'changed', 'late', 'no ticket'])(
  'returns from a cross-file definition to its verified origin only (%s)', async scenario => {
    const file = (path: string) => ({ ...source(path), copy_ticket: snapshotTicket, outline_ticket: snapshotTicket });
    const location = { id: '55555555-5555-4555-8555-555555555555', path: 'src/b.rs', line: 3, column: 2 };
    const normal = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation((name, args) => {
      if (name === 'workspace_file_definitions') return Promise.resolve({ locations: [location], truncated: false });
      if (name === 'open_workspace_definition') return Promise.resolve({
        file: file(location.path), line: location.line, column: location.column,
      });
      return normal(name, args);
    });
    bridge.read.mockImplementation(async (path: string) => file(path));
    await mount('[Source](src/sample.rs#L2)');
    vi.stubGlobal('__TAURI_INTERNALS__', { metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } } });
    await settleCommentFingerprint(() => activate(link));
    const marker = () => container.querySelector('[data-jump]')?.getAttribute('data-line');
    expect(marker()).toBe('2');
    await activate('.file-definition-toggle');
    await activate('.file-definition .button-primary');
    await activate('.file-definition [role=option]');
    expect(marker()).toBe('3');
    expect(document.activeElement?.getAttribute('aria-label')).toBe('Select line 3');
    expect(bridge.read).toHaveBeenCalledExactlyOnceWith('src/sample.rs');
    const changed = { ...file('src/sample.rs'), content: source('src/sample.rs').content.replace('two', 'six') };
    let finish: (() => void) | undefined;
    if (scenario === 'late') {
      bridge.read.mockImplementationOnce(() => new Promise(resolve => { finish = () => resolve(changed); }));
      await activate(sourceTabA);
      expect(finish).toBeTypeOf('function');
      await activate(sourceTabB);
      expect(marker()).toBeUndefined();
    }
    if (scenario === 'changed') bridge.read.mockResolvedValueOnce(changed);
    if (scenario === 'no ticket') bridge.read.mockResolvedValueOnce(source('src/sample.rs'));
    await settleCommentFingerprint(() => activate(sourceTabA));
    const same = scenario === 'unchanged' || scenario === 'late';
    expect(marker()).toBe(same ? '2' : undefined);
    if (finish) await act(async () => finish?.());
    expect(marker()).toBe(same ? '2' : undefined);
    expect(container.querySelector('[data-line="2"] code')?.textContent).toBe(scenario === 'changed' ? 'six' : 'two');
    expect(document.activeElement).toBe(container.querySelector(sourceTabA));
    expect(container.querySelector('[data-source-column], .file-viewer-line[data-selected], .composer-quote')).toBeNull();
    expect(container.querySelector<HTMLButtonElement>('.file-context-bar button')?.disabled).toBe(true);
    await activate(sourceTabB);
    expect(marker()).toBeUndefined();
    await settleCommentFingerprint(() => activate(sourceTabA));
    expect(marker()).toBe(same ? '2' : undefined);
    expect(bridge.read).toHaveBeenCalledTimes(scenario === 'late' ? 6 : 4);
    expect(bridge.invoke.mock.calls.some(([cmd]) => cmd === 'send_prompt')).toBe(false);
    expect(JSON.stringify(localStorage)).not.toContain(location.id);
  },
);

it.each((['definition', 'implementation', 'references'] as const).flatMap(kind =>
  ['approved', 'denied', 'unrelated'].map(mode => ({ kind, mode })),
))(
  'reviews $kind with separate source and target Read prompts and opens by id ($mode)', async ({ kind, mode }) => {
    const command = kind === 'definition' ? 'workspace_file_definitions' : 'workspace_file_locations';
    const singular = kind === 'references' ? 'reference' : kind;
    const ticket = '33333333-3333-4333-8333-333333333333';
    const id = '55555555-5555-4555-8555-555555555555';
    const path = 'src/lines.rs';
    const location = { id, path: 'src/target.rs', line: 3, column: 2 };
    const normal = bridge.invoke.getMockImplementation()!;
    let finish!: () => void;
    let acknowledge!: () => void;
    bridge.invoke.mockImplementation((name, args) => {
      if (name === command) return new Promise(resolve => {
        finish = () => resolve({ locations: mode === 'denied' ? [] : [location], truncated: mode === 'denied' });
      });
      if (name === 'open_workspace_definition') return Promise.resolve({
        file: source(location.path), line: location.line, column: location.column,
      });
      if (name === 'cancel_workspace_file_symbols') return Promise.resolve();
      if (name === 'reply_permission') return new Promise(resolve => {
        acknowledge = () => {
          bridge.agent?.({ payload: { type: 'permission_resolved', request_id: args.requestId, decision: args.decision } });
          resolve(true);
        };
      });
      return normal(name, args);
    });
    const calls = (cmd: string) => bridge.invoke.mock.calls.filter(([name]) => name === cmd).map(([, args]) => args);
    bridge.read.mockImplementation(async (name: string) => ({ ...source(name), outline_ticket: ticket }));
    await mount('[Source](src/lines.rs#L2)');
    await activate(link);
    await activate('.file-definition-toggle');
    if (kind !== 'definition') await activate('[data-lookup-kind="' + kind + '"]');
    expect(calls('workspace_file_definitions')).toHaveLength(0);
    expect(calls('workspace_file_locations')).toHaveLength(0);
    expect(container.querySelector<HTMLInputElement>('.file-definition input')?.value).toBe('2:1');
    await activate('.file-definition .button-primary');
    const [lookup] = calls(command);
    expect(calls('workspace_file_definitions')).toHaveLength(kind === 'definition' ? 1 : 0);
    expect(calls('workspace_file_locations')).toHaveLength(kind === 'definition' ? 0 : 1);
    expect(lookup).toEqual({
      path, expectedWorkspace: '/work/demo', ticket,
      ...(kind === 'definition' ? { line: 2, column: 1 } : { query: { kind, line: 2, column: 1 } }),
      request: { consumer: expect.any(String), sequence: 1 },
    });
    for (const target of [false, true]) {
      const request = {
        id: target ? 'definition-destination' : 'definition-source', action: 'read', session_id: SESSION_ID,
        target: '/work/demo/' + (target ? location.path : path),
        description: !target ? 'Send the displayed source to its configured local language server to find ' + singular + 's.' :
          mode === 'unrelated' ? 'Read another file.' : 'Read a local ' + singular + ' returned by the configured language server.',
      } as const;
      await act(async () => bridge.agent?.({ payload: { type: 'permission_requested', request } }));
      expect(container.querySelector('.file-viewer-layer[inert]')).not.toBeNull();
      expect(container.querySelector('.file-definition')).toBeNull();
      expect(calls('reply_permission')).toHaveLength(target ? 1 : 0);
      const decision = target && mode !== 'approved' ? 'deny' : 'allow';
      await activate('[data-decision="' + decision + '"]');
      expect(calls('reply_permission').at(-1)).toEqual({ requestId: request.id, decision });
      if (target) await act(async () => finish());
      expect(container.querySelector('.file-definition')).toBeNull();
      await act(async () => acknowledge());
    }
    expect(calls('open_workspace_definition')).toHaveLength(0);
    expect(calls('cancel_workspace_file_symbols')).toEqual(mode === 'unrelated' ? [{ request: lookup.request }] : []);
    if (mode === 'approved') {
      expect(document.activeElement?.textContent).toContain(location.path);
      await activate('.file-definition [role=option]');
      expect(calls('open_workspace_definition')).toEqual([{
        ticket, path, expectedWorkspace: '/work/demo', id, request: { consumer: expect.any(String), sequence: 2 },
      }]);
      expect(container.querySelector('.file-tabs [aria-selected=true]')?.getAttribute('aria-label')).toBe(location.path);
      expect(container.querySelector('.file-tabs [aria-label="src/lines.rs"]')).not.toBeNull();
      expect(container.querySelector('.file-viewer-code')?.getAttribute('aria-description')).toContain('Line 3, column 2');
      expect(document.activeElement?.getAttribute('aria-label')).toBe('Select line 3');
    } else {
      expect(container.querySelector('.file-tabs [aria-selected=true]')?.getAttribute('aria-label')).toBe(path);
      expect(container.querySelector('.file-definition [role=option]')).toBeNull();
      if (mode === 'denied') expect(container.querySelector('.file-definition')?.textContent).toContain('Some results were omitted');
      else expect(container.querySelector('.file-definition')).toBeNull();
    }
    expect(bridge.read).toHaveBeenCalledExactlyOnceWith(path);
    expect(calls('send_prompt')).toHaveLength(0);
    expect(JSON.stringify(localStorage)).not.toContain(ticket);
    expect(JSON.stringify(localStorage)).not.toContain(id);
  },
);

it('scopes the rebound command palette to the selected source lines and stages one quote without sending', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ keymapOverrides: { commandPalette: ['F2'] } }));
  await mount('[Source](src/lines.rs#L2-L3)');
  await activate(link);
  const commands = () => pickerKey('F2', { code: 'F2', ctrlKey: false });
  await commands();
  // The link highlight is a destination, never a user selection.
  expect(container.querySelector('.palette-search-input')).toBeNull();
  await activate('[data-line="2"] button');
  await activate('[data-line="3"] button', 'click', { shiftKey: true });
  await pickerKey('k', { code: 'KeyK' });
  expect(container.querySelector('.palette-search-input')).toBeNull();
  expect(container.querySelector<HTMLButtonElement>('.file-context-bar button')?.title).toContain('F2');
  await commands();
  const field = container.querySelector<HTMLInputElement>('.palette-search-input')!;
  expect(field).not.toBeNull();
  expect(document.activeElement).toBe(field);
  expect(container.querySelectorAll('.palette-row')).toHaveLength(1);
  expect(container.querySelector('.palette-row')?.textContent).toContain('Add selection to chat');
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, 'context.addSelection');
    field.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await act(async () => {
    field.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
  });
  expect(container.querySelector('.palette-search-input, .file-viewer-layer')).toBeNull();
  expect(container.querySelectorAll('.composer-quote')).toHaveLength(1);
  expect(container.querySelector('.composer-quote')?.getAttribute('data-quote-detail')).toBe('src/lines.rs:2-3');
  expect(container.querySelector('.composer-quote')?.textContent).toContain('two');
  expect(container.querySelector('.composer-quote')?.textContent).toContain('three');
  expect(bridge.read).toHaveBeenCalledTimes(1);
  expect(bridge.invoke.mock.calls.some(([name]) => ['send_prompt', 'search_workspace_files'].includes(name))).toBe(false);
});

it('drops the selection palette on a permission interruption and never replays an old choice', async () => {
  await mount('[Source](src/lines.rs)');
  await activate(link);
  await activate('[data-line="2"] button');
  const commands = () => pickerKey('k', { code: 'KeyK', shiftKey: true });
  await commands();
  const old = container.querySelector<HTMLElement>('.palette-row')!;
  expect(old).not.toBeNull();
  const request = { id: 'prompt', action: 'read', target: 'src/lines.rs', session_id: SESSION_ID } as const;
  await act(async () => bridge.agent?.({ payload: { type: 'permission_requested', request } }));
  await commands();
  expect(container.querySelector('.file-viewer-layer[inert]')).not.toBeNull();
  expect(container.querySelector('.palette-row')).toBeNull();
  await act(async () => bridge.agent?.({
    payload: { type: 'permission_resolved', request_id: request.id, decision: 'deny' },
  }));
  await act(async () => old.click());
  expect(container.querySelector('.file-viewer-layer:not([inert])')).not.toBeNull();
  expect(container.querySelector('.palette-row, .composer-quote')).toBeNull();
  expect(bridge.read).toHaveBeenCalledTimes(1);
});

async function quickMentionDraft(busy = false) {
  const original = bridge.invoke.getMockImplementation()!;
  const rows = treeListing([snapPath, otherSource]).files;
  bridge.invoke.mockImplementation((cmd, args) => cmd === 'search_workspace_files' ?
    Promise.resolve(rows) : original(cmd, args));
  displayed = snapshot({
    workspace_path: '/work/demo', busy, running_session_id: busy ? SESSION_ID : null,
    running_session_ids: busy ? [SESSION_ID] : [], messages: [userMessage('user', 'Read a file')],
  });
  await act(async () => root.render(createElement(App)));
  const field = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
  act(() => field.focus());
  typeDraft(field, 'Find this word');
  field.setSelectionRange(5, 9, 'backward');
  await pickerKey('p');
  const input = container.querySelector<HTMLInputElement>('.quick-open-input')!;
  expect(document.activeElement).toBe(input);
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 10)); });
  await localKey(input, 'ArrowDown');
  expect(input.getAttribute('aria-keyshortcuts')).toContain('Shift+Enter');
  expect(container.querySelector('.quick-open-row[aria-selected=true]')?.getAttribute('data-path')).toBe(otherSource);
  return { input, field };
}

it.each(['Files', 'Quick Open'])('keeps %s typing and selection through non-menu gestures', async kind => {
  if (kind === 'Files') await openDockFiles();
  const input = kind === 'Files' ? container.querySelector<HTMLInputElement>('.files-filter input')!
    : (await quickMentionDraft()).input;
  const { filterTurn } = watchFilterSearch(() => [snapPath, otherSource]);
  act(() => input.focus());
  await filterTurn(() => localInput(input, '.rs'));
  input.setSelectionRange(1, 3, 'backward');
  const active = input.getAttribute('aria-activedescendant');
  expect(active).toBeTruthy();
  for (const flags of [{ ctrlKey: true }, { metaKey: true }, { altKey: true }, { modifierAltGraph: true },
    { repeat: true }, { isComposing: true }, { keyCode: 229 }]) {
    await localKey(input, 'F10', { shiftKey: true, ...flags });
    expect(getContextMenuRequest()).toBeNull();
    await localKey(input, 'ContextMenu', flags);
    expect(getContextMenuRequest()).toBeNull();
  }
  await localKey(input, 'ContextMenu', { shiftKey: true });
  expect(input.getAttribute('aria-activedescendant')).toBe(active);
  act(() => { input.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
  await localKey(input, 'F10', { shiftKey: true });
  await localKey(input, 'ContextMenu');
  expect(getContextMenuRequest()).toBeNull();
  expect(document.activeElement).toBe(input);
  expect(input.getAttribute('aria-activedescendant')).toBe(kind === 'Files' ? null : active);
  expect([input.value, input.selectionStart, input.selectionEnd, input.selectionDirection]).toEqual(['.rs', 1, 3, 'backward']);
  const finish = async () => act(async () => { input.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
  // Files retires its matches during composition and verifies them again on commit.
  if (kind === 'Files') await filterTurn(finish);
  else await finish();
  expect(input.getAttribute('aria-activedescendant')).toBe(active);
  await localKey(input, 'ContextMenu');
  expect(getContextMenuRequest()?.menuId).toBe(kind === 'Files' ? 'files-tree-context-menu' : 'quick-open-context-menu');
  await localKey(document.activeElement as HTMLElement, 'Escape');
  act(() => { input.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2 })); });
  expect(getContextMenuRequest()?.menuId).toBe('edit-context-menu');
  await localKey(document.activeElement as HTMLElement, 'Escape');
  expect(document.activeElement).toBe(input);
  expect([input.selectionStart, input.selectionEnd, input.selectionDirection]).toEqual([1, 3, 'backward']);
  expect(bridge.read).not.toHaveBeenCalled();
});

it.each(['F10', 'ContextMenu'])('preserves a Quick Open menu at the newly paged result through scroll delivery (%s)', async key => {
  const { input, field } = await quickMentionDraft();
  const { filterTurn } = watchFilterSearch(() => [snapPath, otherSource]);
  await filterTurn(() => localInput(input, '.rs'));
  const list = container.querySelector<HTMLElement>('.quick-open-list')!;
  const last = list.lastElementChild as HTMLElement;
  input.getBoundingClientRect = () => new DOMRect(0, 0, 320, 30);
  list.getBoundingClientRect = () => new DOMRect(0, 40, 320, 100);
  list.firstElementChild!.getBoundingClientRect = () => new DOMRect(0, 40 - list.scrollTop, 320, 30);
  last.getBoundingClientRect = () => new DOMRect(0, 200 - list.scrollTop, 320, 30);
  Object.defineProperty(last, 'offsetTop', { value: 160 });
  await localKey(input, 'PageDown');
  expect(list.scrollTop).toBe(160);
  expect(input.getAttribute('aria-activedescendant')).toBe(last.id);
  expect(last.dataset.path).toBe(otherSource);
  input.setSelectionRange(0, 2, 'backward');
  const open = async () => {
    expect(await localKey(input, key, { shiftKey: key === 'F10' })).toBe(true);
    expect(getContextMenuRequest()?.anchor).toBe(input);
    const item = document.querySelector<HTMLButtonElement>('[data-menu-item="file-open"]')!;
    expect(document.activeElement).toBe(item);
    act(() => { list.dispatchEvent(new Event('scroll')); });
    expect(document.activeElement).toBe(item);
    return item;
  };
  await localKey(await open(), 'Escape');
  expect(document.activeElement).toBe(input);
  expect([input.selectionStart, input.selectionEnd, input.selectionDirection]).toEqual([0, 2, 'backward']);
  await open();
  act(() => { list.dispatchEvent(new WheelEvent('wheel', { deltaY: -3 })); });
  expect(getContextMenuRequest()).toBeNull();
  expect(bridge.read).not.toHaveBeenCalled();
  act(() => input.focus());
  const chosen = await open();
  await act(async () => { chosen.click(); await vi.dynamicImportSettled(); });
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(otherSource);
  expect(field.value).toBe('Find this word');
});

it.each([true, false])('inserts the live Quick Open path at the moving end of the selection while busy=%s', async busy => {
  const { input, field } = await quickMentionDraft(busy);
  const before = bridge.invoke.mock.calls.length;
  expect(await localKey(input, 'Enter', { shiftKey: true })).toBe(true);
  expect(container.querySelector('.quick-open-input')).toBeNull();
  expect(document.activeElement).toBe(field);
  expect(field.value).toBe('Find @' + otherSource + ' this word');
  expect(field.selectionStart).toBe(('Find @' + otherSource + ' ').length);
  expect(field.selectionEnd).toBe(field.selectionStart);
  // Holding Enter through focus transfer must not edit or send again.
  expect(await localKey(field, 'Enter', { shiftKey: true, repeat: true })).toBe(true);
  expect(await localKey(field, 'Enter', { repeat: true })).toBe(true);
  await act(async () => { field.dispatchEvent(new KeyboardEvent('keyup', { key: 'Enter', bubbles: true })); });
  expect(await localKey(field, 'Enter', { shiftKey: true })).toBe(false);
  expect(container.querySelector('.file-viewer-panel')).toBeNull();
  expect(bridge.read).not.toHaveBeenCalled();
  expect(bridge.invoke.mock.calls.slice(before).filter(([cmd]) => /file|prompt|steer|queue/.test(cmd))).toEqual([]);
});

it('undoes a grouped Quick Open path separately from earlier typing, then redoes at the same selection', async () => {
  const { input, field } = await quickMentionDraft();
  await localKey(input, 'Enter', { shiftKey: true });
  const inserted = field.value;
  const cursor = field.selectionStart;
  const prior = Object.getOwnPropertyDescriptor(document, 'execCommand');
  const fire = (event: string) => field.dispatchEvent(new InputEvent(event, {
    inputType: 'historyUndo', bubbles: true, cancelable: true,
  }));
  const restore = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!;
  const command = vi.fn(() => {
    fire('beforeinput');
    restore.call(field, 'Find this word');
    fire('beforeinput');
    restore.call(field, '');
    fire('input');
    return true;
  });
  Object.defineProperty(document, 'execCommand', { configurable: true, value: command });
  try {
    expect(await localKey(field, 'z', { ctrlKey: true, code: 'KeyZ' })).toBe(true);
    expect(command).toHaveBeenCalledExactlyOnceWith('undo');
    expect(field.value).toBe('Find this word');
    expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([5, 9, 'backward']);
    expect(await localKey(field, 'z', { ctrlKey: true, shiftKey: true, code: 'KeyZ' })).toBe(true);
    expect(field.value).toBe(inserted);
    expect([field.selectionStart, field.selectionEnd]).toEqual([cursor, cursor]);
    expect(command).toHaveBeenCalledTimes(1);
  } finally {
    if (prior) Object.defineProperty(document, 'execCommand', prior);
    else Reflect.deleteProperty(document, 'execCommand');
  }
});

it.each(['draft', 'caret', 'hidden', 'watch', 'permission'])('rejects an interrupted Quick Open insertion after %s changes', async reason => {
  const { input, field } = await quickMentionDraft();
  if (reason === 'draft') {
    typeDraft(field, 'Moved');
    typeDraft(field, 'Find this word');
    field.setSelectionRange(5, 9, 'backward');
  }
  if (reason === 'caret') field.setSelectionRange(5, 9, 'forward');
  if (reason === 'hidden') field.hidden = true;
  if (reason === 'watch') await changeSource(otherSource);
  if (reason === 'permission') {
    await act(async () => bridge.agent?.({ payload: { type: 'permission_requested', request: {
      id: 'prompt', action: 'read', target: snapPath, session_id: SESSION_ID,
    } } }));
    expect(input.isConnected).toBe(false);
  }
  await localKey(input, 'Enter', { shiftKey: true });
  expect(field.value).toBe('Find this word');
  expect(bridge.read).not.toHaveBeenCalled();
  expect(bridge.invoke.mock.calls.filter(([cmd]) => /send_prompt|steer|queue/.test(cmd))).toEqual([]);
  if (reason !== 'permission') expect(input.isConnected).toBe(true);
});

async function mountFileHistory() {
  const current: FileTabs = {
    root: SESSION_ID, workspace: '/work/demo',
    active: 'src/first.rs', paths: ['src/first.rs', '2', '3', '4', '5', '6', 'lib/older.rs'],
    closed: ['src/last.rs', 'archive/older.rs', 'archive/first.rs'],
  };
  localStorage.setItem(FILE_TABS_KEY, JSON.stringify([
    { ...current, root: SESSION_ID_2, closed: ['foreign.rs'] },
    { ...current, workspace: '/another', closed: ['other.rs'] },
    current,
  ]));
  const handler = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation((name, args) =>
    name === 'search_workspace_files' ? Promise.resolve([]) : handler(name, args));
  await mount('Files');
  await pickerKey('p');
  expect(document.activeElement).toBe(container.querySelector('.quick-open-input'));
  return current;
}

it('returns Quick Open to its file tool after a WebKit pointer activation without native focus', async () => {
  await mountFileHistory();
  await pickerKey('Tab');
  await activate('[data-path="src/first.rs"]');
  const control = '[aria-label="Open another file"]';
  const tool = container.querySelector<HTMLButtonElement>(control)!;
  (document.activeElement as HTMLElement).blur();
  expect(document.activeElement).toBe(document.body);
  const foreground = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  try {
    await activate(control, 'click', { detail: 1 });
    const query = container.querySelector<HTMLInputElement>('.quick-open-input')!;
    expect(document.activeElement).toBe(query);
    await localKey(query, 'Escape');
    await act(async () => { await new Promise<void>(resolve => requestAnimationFrame(() => resolve())); });
    expect(query.isConnected).toBe(false);
    expect(document.activeElement).toBe(tool);
    expect(bridge.read).toHaveBeenCalledExactlyOnceWith('src/first.rs');
  } finally { foreground.mockRestore(); }
});

it('lets another focused tab win while a pointer-triggered reopen read is pending', async () => {
  const tabs = await mountFileHistory();
  await pickerKey('Tab');
  await activate('[data-path="src/first.rs"]');
  const control = '[aria-label="Reopen src/last.rs"]';
  const tab = container.querySelector<HTMLElement>('.file-tab-label[aria-selected=true]')!;
  let complete!: () => void;
  bridge.read.mockImplementationOnce(() => new Promise(resolve => {
    complete = () => resolve(source('src/last.rs'));
  }));
  tab.blur();
  expect(document.activeElement).toBe(document.body);
  const foreground = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  try {
    await activate(control, 'click', { detail: 1 });
    expect(document.activeElement).toBe(container.querySelector(control));
    tab.focus();
    await act(async () => { complete(); });
    expect(document.activeElement).toBe(tab);
    expect(loadFileTabs()[0]).toEqual(tabs);
    expect(bridge.read.mock.calls).toEqual([['src/first.rs'], ['src/last.rs']]);
  } finally { foreground.mockRestore(); }
});

it('retains a failed file reopen button after pointer activation and respects existing focus', async () => {
  const tabs = await mountFileHistory();
  await pickerKey('Tab');
  await activate('[data-path="src/first.rs"]');
  const control = '[aria-label="Reopen src/last.rs"]';
  const tool = container.querySelector<HTMLButtonElement>(control)!;
  const tab = container.querySelector<HTMLElement>('.file-tab-label[aria-selected=true]')!;
  expect(document.activeElement).toBe(tab);
  const foreground = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  try {
    bridge.read.mockRejectedValue(new Error('The file was moved.'));
    await activate(control, 'click', { detail: 1 });
    expect(document.activeElement).toBe(tab);
    tab.blur();
    expect(document.activeElement).toBe(document.body);
    await activate(control, 'click', { detail: 1 });
    expect(document.activeElement).toBe(tool);
    expect(loadFileTabs()[0]).toEqual(tabs);
    expect(bridge.read.mock.calls).toEqual([['src/first.rs'], ['src/last.rs'], ['src/last.rs']]);
  } finally { foreground.mockRestore(); }
});

it('does not read a neighboring file when Delete or a keyboard close first reveals a clipped viewer tab', async () => {
  const current = await mountFileHistory();
  await pickerKey('Tab');
  await activate('[data-path="src/first.rs"]');
  const saved = container.querySelector<HTMLButtonElement>('.file-tab-label[aria-selected=true]')!;
  expect(document.activeElement).toBe(saved);
  const before = loadFileTabs();
  const cell = clippedTab(saved, 285);
  expect(await localKey(saved, 'Delete')).toBe(true);
  expect(cell.scrollIntoView).toHaveBeenCalledTimes(1);
  expect(await localKey(saved, 'Delete', { repeat: true })).toBe(true);
  expect(document.activeElement).toBe(saved);
  expect(loadFileTabs()).toEqual(before);
  const close = saved.parentElement!.querySelector<HTMLButtonElement>('.file-tab-close')!;
  clippedTab(close, -90);
  await act(async () => close.click());
  expect(cell.scrollIntoView).toHaveBeenCalledTimes(1);
  expect(loadFileTabs()).toEqual(before);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(current.active);
  expect(await localKey(saved, 'Delete')).toBe(true);
  expect(bridge.read.mock.calls).toEqual([[current.active], ['2']]);
  expect(loadFileTabs()[0]?.paths).toEqual(current.paths.slice(1));
});

it('reopens an older scoped file by path and keeps the most recent file and its shortcut', async () => {
  const current = await mountFileHistory();
  const rows = () => [...container.querySelectorAll('.quick-open-row')].map((node) => node.getAttribute('data-path'));
  await pickerKey('Tab');
  expect(rows()).toEqual(current.paths);
  await pickerKey('Tab');
  expect(rows()).toEqual(current.closed);
  await activate('[data-path="archive/older.rs"]');
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith('archive/older.rs');
  expect(loadFileTabs()[0]).toMatchObject({
    root: SESSION_ID, active: 'archive/older.rs', closed: ['src/last.rs', 'archive/first.rs'],
  });
  expect(loadFileTabs().slice(1).map((row) => row.closed)).toEqual([['foreign.rs'], ['other.rs']]);
  const calls = () => bridge.invoke.mock.calls.filter(([name]) => name === 'search_workspace_files').length;
  const prior = calls();
  await activate('.file-tabs [aria-selected=true]', 'contextmenu');
  const history = document.querySelector<HTMLButtonElement>('[data-menu-item="closed-list"]')!;
  expect(history).toBeTruthy();
  await act(async () => history.click());
  expect(container.querySelector('[data-file-scope=closed]')).not.toBeNull();
  expect(rows()).toEqual(['src/last.rs', 'archive/first.rs']);
  expect(calls()).toBe(prior);
  await pickerKey('T', { shiftKey: true, code: 'KeyT' });
  expect(bridge.read).toHaveBeenLastCalledWith('src/last.rs');
  expect(loadFileTabs()[0].closed).toEqual(['archive/first.rs']);
  expect(bridge.invoke.mock.calls.some(([name]) => name === 'send_prompt')).toBe(false);
});

it('closes files to the right in one owner and reopens the nearest file through the normal reader', async () => {
  const current = await mountFileHistory();
  await pickerKey('Tab');
  await activate('[data-path="src/first.rs"]');
  const right = () => document.querySelector<HTMLButtonElement>('[data-menu-item="close-right"]')!;
  const menu = () => activate('.file-tab-label[aria-label="3"]', 'contextmenu');
  await menu();
  expect(right().disabled).toBe(false);
  await act(async () => right().click());
  const paths = ['src/first.rs', '2', '3'];
  const closed = ['4', '5', '6', 'lib/older.rs', ...current.closed];
  expect(loadFileTabs()[0]).toEqual({ ...current, paths, closed });
  expect(document.activeElement).toBe(container.querySelector('.file-tab-label[aria-selected=true]'));
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith('src/first.rs');
  await menu();
  expect(right().disabled).toBe(true);
  await act(async () => {
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
  });
  expect(right()).toBeNull();
  await pickerKey('T', { shiftKey: true, code: 'KeyT' });
  expect(bridge.read).toHaveBeenLastCalledWith('4');
  expect(loadFileTabs()[0]).toEqual({ ...current, active: '4', paths: [...paths, '4'], closed: closed.slice(1) });
  await menu();
  await act(async () => right().click());
  expect(bridge.read.mock.calls).toEqual([['src/first.rs'], ['4'], ['3']]);
  expect(loadFileTabs()[0]).toEqual({ ...current, active: '3', paths, closed });
  expect(loadFileTabs().slice(1).map((row) => row.closed)).toEqual([['foreign.rs'], ['other.rs']]);
  expect(bridge.invoke.mock.calls.some(([name]) => name === 'send_prompt')).toBe(false);
});

it('does not replace the newer open file when a selected history entry finishes reading late', async () => {
  await mountFileHistory();
  await pickerKey('Tab', { shiftKey: true });
  let finish!: (file: WorkspaceFileContent) => void;
  bridge.read.mockReturnValueOnce(new Promise<WorkspaceFileContent>((resolve) => { finish = resolve; }));
  await activate('[data-path="archive/older.rs"]');
  await pickerKey('t');
  await pickerKey('Tab');
  await activate('[data-path="lib/older.rs"]');
  await act(async () => finish({ ...source('archive/older.rs'), content: 'obsolete' }));
  expect(bridge.read.mock.calls).toEqual([['archive/older.rs'], ['lib/older.rs']]);
  expect(container.querySelector('.file-tabs [aria-selected=true]')?.getAttribute('aria-label')).toBe('lib/older.rs');
  expect(container.textContent).not.toContain('obsolete');
  expect(loadFileTabs()[0].active).toBe('lib/older.rs');
});

it('revokes the picker and its pending file when the displayed conversation is replaced with the same ID', async () => {
  await mountFileHistory();
  await pickerKey('Tab');
  let finish!: (file: WorkspaceFileContent) => void;
  bridge.read.mockReturnValueOnce(new Promise<WorkspaceFileContent>((resolve) => { finish = resolve; }));
  await activate('[data-path="lib/older.rs"]');
  await pickerKey('t');
  await pickerKey('Tab', { shiftKey: true });
  expect(container.querySelector('.quick-open-panel')).not.toBeNull();
  const replacement = session({ created_at: session().created_at + 100 });
  displayed = snapshot({ session: replacement, sessions: [replacement] });
  await act(async () => bridge.agent?.({
    payload: { type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 },
  }));
  await act(async () => finish({ ...source('lib/older.rs'), content: 'other owner' }));
  expect(container.querySelector('.quick-open-panel')).toBeNull();
  expect(container.querySelector('.file-viewer-layer')).toBeNull();
  expect(container.textContent).not.toContain('other owner');
  expect(bridge.read).toHaveBeenCalledOnce();
});

async function openReview() {
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'R', code: 'KeyR', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
    }));
  });
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(container.querySelector('.review-diff-pane')).toBeTruthy();
}

it.each(['denied', 'pending refresh', 'different path', 'success'])(
  'follows a reply link in Files only after the same read succeeds (%s)', async outcome => {
    const original = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (cmd: string, args: unknown) =>
      cmd === 'list_workspace_tree' ? treeListing(['src/file.rs', 'src/other.rs']) : original(cmd, args));
    let finish!: (file: WorkspaceFileContent) => void;
    let fail!: (error: Error) => void;
    bridge.read.mockImplementationOnce(() => new Promise<WorkspaceFileContent>((resolve, reject) => {
      finish = resolve;
      fail = reject;
    }));
    await mount('[source](src/file.rs)');
    await activate('.dock-trigger[aria-label="Open Files tab"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await activate(link);
    const expanded = () => container.querySelector(dockCell('src'))?.getAttribute('aria-expanded');
    expect(bridge.read).toHaveBeenCalledTimes(1);
    expect(expanded()).toBe('false');
    if (outcome === 'pending refresh') await activate('[aria-label="Refresh files"]');
    await act(async () => {
      if (outcome === 'denied') fail(new Error('Denied'));
      else finish(source(outcome === 'different path' ? 'src/other.rs' : 'src/file.rs'));
    });
    expect(expanded()).toBe(outcome === 'success' ? 'true' : 'false');
    expect(container.querySelector('[data-files-tree]')?.contains(document.activeElement)).toBe(false);
    expect(bridge.read).toHaveBeenCalledTimes(1);
  },
);

it('opens encoded Markdown only on activation through the guarded viewer and restores the link focus', async () => {
  await mount('[**source**](file:///work/demo/src/file%20name.rs#L2-L3)');
  expect(container.querySelector(link)?.getAttribute('title')).toBe('Open src/file name.rs at line 2');
  expect(container.querySelector('.md-body [href]')).toBeNull();
  expect(bridge.read).not.toHaveBeenCalled();
  expect((await activate(link + ' strong')).defaultPrevented).toBe(true);
  expect(bridge.invoke).toHaveBeenCalledWith('read_workspace_file', { path: 'src/file name.rs', viewerWorkspace: '/work/demo' });
  expect(Array.from(container.querySelectorAll('[data-jump-range]'), (row) => row.getAttribute('data-line')))
    .toEqual(['2', '3']);
  expect(container.querySelector('.file-viewer-line[data-selected]')).toBeNull();
  expect(container.querySelector('.file-viewer-line[data-jump]')?.textContent).toContain('two');
  expect(container.querySelector('.file-tabs [aria-selected=true]')?.getAttribute('aria-label')).toBe('src/file name.rs');
  await activate('button[aria-label="Close file viewer"]');
  await act(async () => { await new Promise<void>((done) => requestAnimationFrame(() => done())); });
  expect(document.activeElement).toBe(container.querySelector(link));
  expect(bridge.external).not.toHaveBeenCalled();
});

const preview = '[data-markdown-preview]';
const previewLink = preview + ' a[href]';

function markdown(path: string, content: string): WorkspaceFileContent {
  return { ...source(path), extension: 'md', language: 'Markdown', content };
}

it('keeps the full Unicode filename and path accessible across compact preview, Find and source headers', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ zoom: 120, sidebarVisible: true }));
  const name = '資料-📖-ガイド-'.repeat(8) + 'notes.md';
  const path = 'docs/案内/' + name;
  bridge.read.mockResolvedValueOnce({ ...markdown(path, 'Trace\n'), dir: 'docs/案内' });
  await mount('[Guide](' + path + ')');
  await activate(link);
  const panel = container.querySelector<HTMLElement>('.file-viewer-panel')!;
  const title = document.getElementById(panel.getAttribute('aria-labelledby')!)!;
  const description = document.getElementById(panel.getAttribute('aria-describedby')!)!;
  expect(title.title).toBe(name);
  expect(description.title).toBe(path);
  expect(panel.querySelector('[role=tab][aria-selected=true]')?.getAttribute('aria-label')).toBe(path);
  const group = panel.querySelector('.file-viewer-file-actions')!;
  expect(group.querySelectorAll('button[aria-label]')).toHaveLength(5);
  expect(group.querySelector('[data-open-in-menu]')?.getAttribute('aria-label')).toBe('More file actions');
  await activate('.file-find-toggle');
  expect(document.activeElement).toBe(panel.querySelector('.file-find-bar input'));
  await activate('.file-find-bar .find-close');
  await activate('[data-file-view-mode=source]');
  expect(panel.querySelector('.file-viewer-code')).toBeTruthy();
  expect(panel.querySelector('.file-viewer-file-actions')).toBe(group);
  expect(title.textContent).toBe(name);
  expect(description.textContent).toBe(path);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(path);
});

async function openGuide(content: string) {
  bridge.read.mockResolvedValueOnce(markdown('docs/guide.md', content));
  await mount('[Guide](docs/guide.md)');
  await activate(link);
  expect(container.querySelector(previewLink)).not.toBeNull();
}

const codeLink = preview + ' a[data-inline-file]';
async function openCodeGuide(content: string) {
  bridge.read.mockResolvedValueOnce({ ...markdown('docs/guide.md', content), dir: 'docs' });
  await mount('[Guide](docs/guide.md)');
  await activate(link);
  const anchor = container.querySelector<HTMLAnchorElement>(codeLink)!;
  expect(anchor).not.toBeNull();
  const box = new DOMRect(0, 0, 128, 20);
  anchor.getClientRects = () => [box] as unknown as DOMRectList;
  container.querySelector('.file-preview-scroll')!.getBoundingClientRect = () => box;
  anchor.focus();
  return anchor;
}

function folderListing(answer: () => Promise<ReturnType<typeof treeListing>>) {
  const invoke = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation((cmd: string, args: unknown) => cmd === 'list_workspace_tree' ? answer() : invoke(cmd, args));
}

async function showFileInTree() {
  await activate('[data-open-in-menu]');
  const item = document.querySelector<HTMLButtonElement>('[data-menu-item="show-in-files"]')!;
  expect(item?.textContent).toContain('Show in Files');
  await act(async () => { item.focus(); item.click(); });
  await act(async () => { await vi.dynamicImportSettled(); });
}

const launchProject = '[data-menu-item="open-file-in-project"]';

function projectEditorFixture(preferred = 'zed', invokeLaunch: () => Promise<void> = async () => {}) {
  localStorage.setItem(EXTERNAL_EDITOR_KEY, preferred);
  const invoke = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation((command: string, args: unknown) => {
    if (command === 'open_in_editors') return Promise.resolve(['vscode', 'zed', 'sublime'].map((id) => ({
      id, label: id, available: true,
    })));
    if (command === 'open_file_in_project') return invokeLaunch();
    return invoke(command, args);
  });
  return () => bridge.invoke.mock.calls.filter(([name]) => ['open_file_in_project', 'open_in_editor',
    'open_in_terminal', 'save_workspace_copy', 'send_prompt'].includes(name));
}

it('opens only the selected preview and its verified project after a fresh menu activation', async () => {
  let finish!: () => void;
  const launch = projectEditorFixture('zed', () => new Promise<void>((resolve) => { finish = resolve; }));
  await displaySnapshot(false);
  await activate('[data-open-in-menu]');
  const item = () => document.querySelector<HTMLButtonElement>(launchProject)!;
  expect(item().textContent).toContain('Open file and project in Zed');
  expect(launch()).toEqual([]);
  await act(async () => { item().focus(); item().click(); });
  expect(launch()).toEqual([['open_file_in_project', { request: {
    ticket: snapshotTicket, path: snapPath, editor: 'zed', expectedWorkspace: '/work/demo',
  } }]]);
  expect(document.activeElement).toBe(container.querySelector('[data-open-in-menu]'));
  await activate('[data-open-in-menu]');
  await act(async () => { item().focus(); item().click(); });
  expect(launch()).toHaveLength(1);
  await act(async () => finish());
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(snapPath);
  expect(JSON.stringify(localStorage)).not.toContain(snapshotTicket);
});

it.each(['unsupported', 'unticketed', 'malformed', 'binary', 'truncated', 'oversized', 'label'])(
  'withholds project launch from a %s source but preserves file actions', async (reason) => {
    const launch = projectEditorFixture(reason === 'unsupported' ? 'sublime' : 'zed');
    const file = source(snapPath);
    file.copy_ticket = reason === 'unticketed' ? undefined : reason === 'malformed' ? 'other' : snapshotTicket;
    if (reason === 'binary') file.binary = true;
    if (reason === 'truncated') file.truncated = true;
    if (reason === 'oversized') file.size = 512 * 1024 + 1;
    if (reason === 'label') file.name = 'other.rs';
    bridge.read.mockResolvedValueOnce(file);
    await mount('[Source](src/lines.rs)');
    await activate(link);
    await activate('[data-open-in-menu]');
    expect(document.querySelector(launchProject)).toBeNull();
    expect(document.querySelector('[data-menu-item="editor:zed"]')).not.toBeNull();
    expect(document.querySelector('[data-menu-item="reveal"]')).not.toBeNull();
    expect(launch()).toEqual([]);
  },
);

it('rejects a project menu that outlives its source revision', async () => {
  const launch = projectEditorFixture();
  await displaySnapshot(false);
  await activate('[data-open-in-menu]');
  const item = document.querySelector<HTMLButtonElement>(launchProject)!;
  expect(item).not.toBeNull();
  await changeSource(snapPath);
  await act(async () => { item.focus(); item.click(); });
  expect(launch()).toEqual([]);
});

const jumpPage = { ...branchPage, selected: 'lines.rs' };
function omittedSourceFixture(page: () => Promise<unknown>, paths = ['README.md', 'lib/base.rs'], token = snapshotTicket,
  truncated = true) {
  const original = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation(async (cmd: string, args: { statusTicket?: string }) => {
    if (cmd === 'list_workspace_tree') return {
      ...treeListing(paths, truncated), git_ticket: token,
      ...(args.statusTicket ? { git_status: { changes: [[0, 'M ']], partial: true } } : {}),
    };
    if (cmd === 'list_workspace_directory') return page();
    if (cmd === 'cancel_workspace_file_search') return;
    return original(cmd, args);
  });
}

it.each(['closed', 'mounted', 'git'])('reveals an omitted source against one %s listing without reopening it', async state => {
  omittedSourceFixture(async () => jumpPage);
  if (state === 'closed') await displaySnapshot(false);
  else {
    await mount('[Source](src/lines.rs#L2)');
    await dockClick('.dock-trigger[aria-label="Open Files tab"]');
    if (state === 'git') await activate('[aria-label="Show Git status"]');
    await dockClick(link);
    expect(directoryCalls()).toHaveLength(1);
  }
  const before = loadFileTabs();
  await showFileInTree();
  const match = container.querySelector(dockCell(snapPath));
  expect(match?.getAttribute('data-tree-kind')).toBe('file');
  expect(document.activeElement).toBe(match);
  expect(container.querySelector('.file-viewer-panel')).toBeNull();
  expect(loadFileTabs()).toEqual(before);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(snapPath);
  expect(directoryCalls()).toHaveLength(state === 'closed' ? 1 : 2);
  for (const args of directoryCalls()) expect(args).toMatchObject({
    expectedWorkspace: '/work/demo', listingTicket: snapshotTicket,
    directory: { folder: 'src', focus: 'lines.rs', after: null },
  });
  const listings = bridge.invoke.mock.calls.filter(([cmd]) => cmd === 'list_workspace_tree');
  expect(listings).toHaveLength(state === 'git' ? 2 : 1);
  expect(listings.filter(([, args]) => args.statusTicket)).toHaveLength(state === 'git' ? 1 : 0);
  expect(container.querySelector('[aria-label="Show Git status"]')?.getAttribute('aria-pressed')).toBe(String(state === 'git'));
  if (state === 'git') {
    expect(container.querySelector(dockCell('README.md'))?.getAttribute('aria-label')).toContain('Modified');
    expect(match?.getAttribute('aria-label')).toBe(snapPath);
  }
  expect(JSON.stringify(localStorage)).not.toContain(snapshotTicket);
});

it.each(['denied', 'wrong file', 'foreign', 'hidden', 'collision', 'ancestor', 'duplicate', 'no ticket', 'complete'])(
  'keeps the active file and focus after a %s omitted-source check', async reason => {
    const paths = reason === 'collision' ? [snapPath + '/other.md'] : reason === 'ancestor' ? ['src']
      : reason === 'duplicate' ? ['other', 'other'] : ['README.md'];
    omittedSourceFixture(async () => {
      if (reason === 'denied') throw new Error('private host refusal');
      if (reason === 'wrong file') return { ...jumpPage, selected: 'not-lines.rs' };
      if (reason === 'foreign') return { ...jumpPage, folder: 'lib' };
      if (reason === 'hidden') return { ...jumpPage, entries: [{ name: '.env', directory: false }] };
      return jumpPage;
    }, paths, reason === 'no ticket' ? 'invalid' : snapshotTicket, reason !== 'complete');
    await displaySnapshot(false);
    const documentBefore = container.querySelector('.file-viewer-panel');
    const before = loadFileTabs();
    await showFileInTree();
    expect(directoryCalls()).toHaveLength(['denied', 'wrong file', 'foreign', 'hidden'].includes(reason) ? 1 : 0);
    expect(container.querySelector('.file-viewer-panel')).toBe(documentBefore);
    expect(document.activeElement).toBe(container.querySelector('[data-open-in-menu]'));
    expect(container.textContent).not.toContain('private host refusal');
    expect(container.querySelector(dockCell(snapPath))).toBeNull();
    expect(loadFileTabs()).toEqual(before);
    expect(bridge.read).toHaveBeenCalledExactlyOnceWith(snapPath);
  },
);

it('retires the pending source reveal immediately on a mounted listing refresh', async () => {
  let finish!: (page: typeof jumpPage) => void;
  let lookups = 0;
  omittedSourceFixture(async () => ++lookups === 1 ? jumpPage : new Promise(resolve => { finish = resolve; }));
  await mount('[Source](src/lines.rs#L2)');
  await dockClick('.dock-trigger[aria-label="Open Files tab"]');
  await dockClick(link);
  await showFileInTree();
  expect(directoryCalls()).toHaveLength(2);
  const current = container.querySelector('.file-viewer-panel');
  await activate('[aria-label="Refresh files"]');
  expect(bridge.invoke).toHaveBeenCalledWith('cancel_workspace_file_search', { request: directoryCalls()[1].request });
  const focused = document.activeElement;
  await act(async () => finish(jumpPage));
  expect(container.querySelector('.file-viewer-panel')).toBe(current);
  expect(document.activeElement).toBe(focused);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(snapPath);
});

it.each(['watcher', 'permission', 'keyboard', 'refresh'])('retires a pending folder check on %s', async reason => {
  let finish!: (page: typeof jumpPage) => void;
  omittedSourceFixture(() => new Promise(resolve => { finish = resolve; }));
  await displaySnapshot(false);
  await showFileInTree();
  expect(directoryCalls()).toHaveLength(1);
  const viewer = container.querySelector('.file-viewer-panel');
  const before = loadFileTabs();
  if (reason === 'watcher') await changeSource(snapPath);
  if (reason === 'keyboard') await localKey(document.activeElement as HTMLElement, 'ArrowDown');
  if (reason === 'refresh') await changeSource('lib/base.rs');
  if (reason === 'permission') {
    await act(async () => bridge.agent?.({ payload: { type: 'permission_requested', request: {
      id: 'visible', action: 'read', target: snapPath, session_id: SESSION_ID,
    } } }));
    expect(container.querySelector('.file-viewer-layer[inert]')).not.toBeNull();
    await act(async () => bridge.agent?.({ payload: {
      type: 'permission_resolved', request_id: 'visible', decision: 'allow',
    } }));
  }
  expect(bridge.invoke).toHaveBeenCalledWith('cancel_workspace_file_search', { request: directoryCalls()[0].request });
  const focus = document.activeElement;
  await act(async () => finish(jumpPage));
  expect(document.activeElement).toBe(focus);
  expect(container.querySelector('.file-viewer-panel')).toBe(viewer);
  expect(container.querySelector(dockCell(snapPath))).toBeNull();
  expect(loadFileTabs()).toEqual(before);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(snapPath);
});

it('reveals the full active source path and keeps its tab without a second read or native reveal', async () => {
  folderListing(async () => treeListing(['other/lines.rs', snapPath], true));
  await displaySnapshot(false);
  const before = loadFileTabs();
  const initialCalls = bridge.invoke.mock.calls.length;
  await showFileInTree();
  const match = container.querySelector(dockCell(snapPath));
  expect(match?.getAttribute('data-tree-kind')).toBe('file');
  expect(document.activeElement).toBe(match);
  expect(container.querySelector(dockCell('other'))?.getAttribute('aria-expanded')).toBe('false');
  expect(container.querySelector('.file-viewer-panel')).toBeNull();
  expect(loadFileTabs()).toEqual(before);
  expect(readCalls().map(([name]) => name)).toEqual(['read_workspace_file', 'workspace_file_stat', 'list_workspace_tree']);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(snapPath);
  expect(bridge.invoke.mock.calls.slice(initialCalls).filter(([cmd]) => /reveal|open_in/.test(cmd))).toEqual([]);
  expect(bridge.external).not.toHaveBeenCalled();
});

it('keeps existing expansions while revealing a Unicode filename under an already open Files tab', async () => {
  await openDockFiles([], [otherSource, 'lib/keep.rs']);
  await activate(dockCell('lib'));
  await dockClick(dockCell(otherSource));
  await showFileInTree();
  expect(document.activeElement).toBe(container.querySelector(dockCell(otherSource)));
  expect(container.querySelector(dockCell('lib'))?.getAttribute('aria-expanded')).toBe('true');
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(otherSource);
  expect(readCalls().filter(([name]) => name === 'list_workspace_tree')).toHaveLength(2);
});

it('offers no in-app reveal for a file with a mismatched displayed label', async () => {
  bridge.read.mockResolvedValueOnce({ ...source(snapPath), name: 'different.rs' });
  await mount('[Source](src/lines.rs)');
  await activate(link);
  await activate('[data-open-in-menu]');
  expect(document.querySelector('[data-menu-item="reveal"]')).not.toBeNull();
  expect(document.querySelector('[data-menu-item="show-in-files"]')).toBeNull();
  expect(readCalls().filter(([name]) => name === 'list_workspace_tree')).toEqual([]);
});

it('does not request a listing from a stale menu after a watcher invalidation', async () => {
  await displaySnapshot(false);
  await activate('[data-open-in-menu]');
  const item = document.querySelector<HTMLButtonElement>('[data-menu-item="show-in-files"]')!;
  expect(item).not.toBeNull();
  await changeSource(snapPath);
  await act(async () => { item.focus(); item.click(); });
  expect(readCalls().filter(([name]) => name === 'list_workspace_tree')).toEqual([]);
  expect(container.querySelector('.file-viewer-panel')).not.toBeNull();
});

it.each(['missing', 'collision', 'malformed', 'failed'])('retains a preview on a %s file lookup', async reason => {
  folderListing(async () => {
    if (reason === 'failed') throw new Error('private error');
    const rows = treeListing(reason === 'missing' ? ['src/guide.md'] : ['docs/guide.md'], true);
    if (reason === 'collision') rows.files.push(...treeListing(['docs/guide.md/details.md']).files);
    if (reason === 'malformed') rows.files[0].dir = 'src';
    return rows;
  });
  await openCodeGuide('See `labels/`');
  const before = loadFileTabs();
  const view = container.querySelector<HTMLElement>('.file-preview-scroll')!;
  view.scrollTop = 160;
  await showFileInTree();
  expect(document.activeElement).toBe(container.querySelector('[data-open-in-menu]'));
  expect(container.querySelector('.file-preview-scroll')).toBe(view);
  expect(view.scrollTop).toBe(160);
  expect(loadFileTabs()).toEqual(before);
  expect(container.textContent).not.toContain('private error');
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith('docs/guide.md');
  expect(readCalls().filter(([name]) => name === 'list_workspace_tree')).toHaveLength(1);
});

it.each(['permission', 'watcher', 'keyboard'])('discards a pending file reveal after a %s interruption', async reason => {
  let finish!: (listing: ReturnType<typeof treeListing>) => void;
  folderListing(() => new Promise(done => { finish = done; }));
  await displaySnapshot(false);
  await showFileInTree();
  if (reason === 'permission') {
    await act(async () => bridge.agent?.({ payload: { type: 'permission_requested', request: {
      id: 'prompt', action: 'read', target: snapPath, session_id: SESSION_ID,
    } } }));
    expect(container.querySelector('.file-viewer-layer[inert]')).not.toBeNull();
    await act(async () => bridge.agent?.({ payload: {
      type: 'permission_resolved', request_id: 'prompt', decision: 'allow',
    } }));
  }
  if (reason === 'watcher') await changeSource(snapPath);
  if (reason === 'keyboard') await localKey(document.activeElement as HTMLElement, 'ArrowDown');
  await act(async () => finish(treeListing([snapPath])));
  expect(container.querySelector('.file-viewer-panel')).not.toBeNull();
  expect(container.querySelector(dockCell(snapPath))).toBeNull();
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(snapPath);
});

it.each(['valid', 'empty', 'foreign', 'hidden', 'denied', 'collision'])(
  'verifies an omitted folder in a Markdown preview before leaving it on a %s answer', async result => {
    const ok = result === 'valid' || result === 'empty';
    folderPageFixture(async () => {
      if (result === 'denied') throw new Error('host private');
      if (result === 'hidden') return { ...folderReceipt, entries: [{ name: '.env', directory: false }] };
      if (result === 'foreign') return { ...folderReceipt, folder: 'src/views2' };
      return result === 'empty' ? { ...folderReceipt, entries: [] } : folderReceipt;
    });
    folderListing(async () => ({
      ...treeListing([result === 'collision' ? 'src/views' : 'docs/guide.md'], true), git_ticket: snapshotTicket,
    }));
    const link = await openCodeGuide('See `../src/views/`');
    const before = loadFileTabs();
    await dockClick(codeLink);
    expect(directoryCalls()).toHaveLength(result === 'collision' ? 0 : 1);
    expect(bridge.read).toHaveBeenCalledExactlyOnceWith('docs/guide.md');
    expect(loadFileTabs()).toEqual(before);
    expect(container.textContent).not.toContain('host private');
    if (ok) {
      const folder = container.querySelector(dockCell('src/views'));
      expect(folder?.getAttribute('aria-expanded')).toBe('true');
      expect(document.activeElement).toBe(folder);
      expect(container.querySelector(preview)).toBeNull();
      expect(readCalls().filter(([cmd]) => cmd === 'list_workspace_tree')).toHaveLength(1);
    } else {
      expect(document.activeElement).toBe(link);
      expect(container.querySelector(codeLink)).toBe(link);
    }
  },
);

it('hands the exact verified preview folder to Files once and keeps the Markdown tab open', async () => {
  folderListing(async () => treeListing(['src/views/panel.ts', 'src/sibling.ts']));
  const anchor = await openCodeGuide('See `../src/views/` for details');
  const before = loadFileTabs();
  await activate(codeLink, 'auxclick', { button: 1 });
  await activate(codeLink, 'click', { metaKey: true });
  expect(readCalls().map(([name]) => name)).toEqual(['read_workspace_file', 'workspace_file_stat']);
  expect(readCalls().map(([, args]) => args.path)).toEqual(['docs/guide.md', 'docs/guide.md']);
  expect(anchor.textContent).toBe('../src/views/');
  await dockClick(codeLink);
  expect(document.activeElement).toBe(container.querySelector(dockCell('src/views')));
  expect(container.querySelector(dockCell('src/views/panel.ts'))).not.toBeNull();
  expect(container.querySelector(preview)).toBeNull();
  expect(loadFileTabs()).toEqual(before);
  expect(readCalls().map(([name]) => name)).toEqual(['read_workspace_file', 'workspace_file_stat', 'list_workspace_tree']);
  expect(bridge.invoke).toHaveBeenCalledWith('list_workspace_tree', {
    limit: 2000, expectedWorkspace: '/work/demo', statusTicket: undefined,
  });
  expect(bridge.external).not.toHaveBeenCalled();
});

it.each(['missing', 'hidden', 'malformed', 'failed'])('keeps the current preview on a %s folder', async reason => {
  folderListing(async () => {
    if (reason === 'failed') throw new Error('private error');
    const rows = treeListing([reason === 'missing' ? 'docs/labels1/title.ts' :
      reason === 'hidden' ? 'docs/labels/.env' : 'docs/labels/title.ts'], true);
    if (reason === 'malformed') rows.files[0].name = 'wrong';
    return rows;
  });
  const anchor = await openCodeGuide('See `labels/`');
  const before = loadFileTabs();
  const view = container.querySelector<HTMLElement>('.file-preview-scroll')!;
  view.scrollTop = 150;
  await activate(codeLink);
  expect(view.scrollTop).toBe(150);
  expect(document.activeElement).toBe(anchor);
  expect(container.querySelector(codeLink)).toBe(anchor);
  expect(loadFileTabs()).toEqual(before);
  expect(container.textContent).not.toContain('private error');
  expect(readCalls().map(([name]) => name)).toEqual(['read_workspace_file', 'workspace_file_stat', 'list_workspace_tree']);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith('docs/guide.md');
});

it('keeps an edited source comment and the currently displayed folder label on a blocked preview action', async () => {
  const anchor = await openCodeGuide('See `assets/`');
  const draft = document.createElement('textarea');
  draft.dataset.sourceEditor = '';
  draft.value = 'Keep this draft';
  container.append(draft);
  await activate(codeLink);
  expect(draft.isConnected).toBe(true);
  expect(draft.value).toBe('Keep this draft');
  expect(container.querySelector(codeLink)).toBe(anchor);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith('docs/guide.md');
  expect(readCalls().filter(([name]) => name === 'list_workspace_tree')).toEqual([]);
});

it.each(['source', 'focus', 'keyboard', 'changed'])('drops the late folder response after %s changes', async reason => {
  let finish!: (listing: ReturnType<typeof treeListing>) => void;
  folderListing(() => new Promise(done => { finish = done; }));
  const anchor = await openCodeGuide('See `assets/`');
  await activate(codeLink);
  if (reason === 'source') await activate('[data-file-view-mode=source]');
  if (reason === 'focus') {
    await act(async () => { container.querySelector<HTMLElement>('.file-tab-label')!.focus(); anchor.focus(); });
  }
  if (reason === 'keyboard') await localKey(anchor, 'ArrowDown');
  if (reason === 'changed') anchor.textContent = 'New text';
  await act(async () => finish(treeListing(['docs/assets/file.ts'])));
  expect(container.querySelector('.file-viewer-panel')).not.toBeNull();
  expect(container.querySelector(dockCell('docs/assets'))).toBeNull();
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith('docs/guide.md');
});

it('only follows a visible, unmodified inline-code gesture from this exact preview', async () => {
  const anchor = await openCodeGuide('Source `../src/lib.rs:2:3` and `../.env`');
  expect(container.querySelectorAll(codeLink)).toHaveLength(1);
  expect(anchor.tabIndex).toBe(0);
  expect(anchor.draggable).toBe(false);
  const code = anchor.querySelector('code')!;
  for (const init of [{ repeat: true }, { isComposing: true }, { metaKey: true }, { altKey: true }]) {
    const enter = new KeyboardEvent('keydown', { ...init, key: 'Enter', bubbles: true, cancelable: true });
    expect(anchor.dispatchEvent(enter)).toBe(false);
  }
  document.getSelection()!.selectAllChildren(code);
  await activate(codeLink + ' code');
  document.getSelection()!.removeAllRanges();
  await activate(codeLink, 'auxclick', { button: 1 });
  await activate(codeLink, 'click', { ctrlKey: true });
  anchor.hidden = true;
  await activate(codeLink);
  anchor.hidden = false;
  const href = anchor.getAttribute('href')!;
  anchor.setAttribute('href', 'else.md');
  await activate(codeLink);
  anchor.setAttribute('href', href);
  code.textContent = 'other.rs';
  await activate(codeLink);
  code.textContent = '../src/lib.rs:2:3';
  expect(bridge.read).toHaveBeenCalledTimes(1);
  await activate(codeLink + ' code');
  expect(bridge.read).toHaveBeenCalledTimes(2);
  expect(bridge.read).toHaveBeenLastCalledWith('src/lib.rs');
  expect(container.querySelector('.file-viewer-code')?.getAttribute('aria-description')).toBe('Line 2, column 3 highlighted');
  expect(anchor.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }))).toBe(false);
  expect(bridge.read).toHaveBeenCalledTimes(2);
  expect(bridge.external).not.toHaveBeenCalled();
  expect(window.open).not.toHaveBeenCalled();
});

it('seeks a local inline Markdown heading without reading the document again', async () => {
  await openCodeGuide('`guide.md#usage`\n\n## Usage');
  await activate(codeLink);
  expect(document.activeElement).toBe(container.querySelector(preview + ' h2'));
  expect(bridge.read).toHaveBeenCalledTimes(1);
  expect(bridge.external).not.toHaveBeenCalled();
});

it.each([
  [':2:3', 'x', '🦊', 3, 2],
  ['#L2C3', 'x', '🦊', 3, 2],
  ['#L2C2', 'x', '🦊', 2, 2],
  [':2:2', '\t', '𐐨', 2, 2],
  ['#L2C3', 'a ', '👩🏽‍💻', 3, 3],
  [':2:8', 'a ', '👩🏽‍💻', 8, 8],
  ['#L2C9', 'a ', '👩🏽‍💻', 9, 8],
  [':2:5', '🇨🇦', '🇺🇸', 5, 5],
  ['#L2C3', 'a', 'e\u0301', 3, 2],
] as const)('highlights the whole grapheme at %s in "%s%s" only in the original source', async (suffix, before, glyph, column, offset) => {
  const path = 'src/name.rs';
  const line = before + glyph + 'z';
  const first = { ...source(path), content: 'first\r\n' + line + '\r\nlast' };
  // Catch lookups on the leading surrogate even on engines that would
  // correctly resolve it. WebKit can include the character to its left.
  const parts: Intl.Segments = Object.getPrototypeOf(new Intl.Segmenter().segment(''));
  const lookup = vi.spyOn(parts, 'containing');
  onTestFinished(() => { lookup.mockRestore(); });
  const original = Object.getOwnPropertyDescriptor(Range.prototype, 'getBoundingClientRect');
  const measured: string[] = [];
  Object.defineProperty(Range.prototype, 'getBoundingClientRect', {
    configurable: true,
    value(this: Range) {
      measured.push(this.toString());
      return new DOMRect(10, 8, 14, 16);
    },
  });
  try {
    bridge.read.mockResolvedValueOnce(first);
    await mount('[Source](file:///D:/Work/src/name.rs' + suffix + ')', false, 'd:\\Work');
    expect(container.querySelector(link)?.getAttribute('title')).toBe('Open src/name.rs at line 2, column ' + column);
    expect(bridge.read).not.toHaveBeenCalled();
    await activate(link);
    expect(bridge.read).toHaveBeenCalledExactlyOnceWith(path);
    expect(document.activeElement).toBe(container.querySelector('[data-line="2"] button'));
    expect(container.querySelector('.file-viewer-code')?.getAttribute('aria-description')).toBe('Line 2, column ' + column + ' highlighted');
    expect(container.querySelector('[data-file-match]')).not.toBeNull();
    expect(container.querySelector('[data-line="2"] .file-viewer-text')?.textContent).toBe(line);
    expect(lookup).toHaveBeenCalledWith(offset);
    expect(measured).toContain(glyph);
    expect(measured).not.toContain(before + glyph);
    expect(container.querySelector('[data-selected].file-viewer-line, .composer-quote')).toBeNull();
    bridge.read.mockResolvedValueOnce({ ...first, content: 'first\r\nx🪐z\r\nlast' });
    await activate('[data-refresh-file]');
    expect(container.querySelector('.file-viewer-code')?.textContent).toContain('x🪐z');
    expect(container.querySelector('[data-file-match], [data-jump], .composer-quote')).toBeNull();
    expect(container.querySelector('.file-viewer-code')?.getAttribute('aria-description')).toBeNull();
    expect(bridge.external).not.toHaveBeenCalled();
  } finally {
    if (original) Object.defineProperty(Range.prototype, 'getBoundingClientRect', original);
    else Reflect.deleteProperty(Range.prototype, 'getBoundingClientRect');
  }
});

it.each(['🦊', '👩🏽‍💻', '🇺🇸', 'e\u0301'])('keeps %s intact at each possible long source run boundary', glyph => {
  for (let offset = 0; offset < glyph.length; offset++) {
    const prefix = ' '.repeat(SOURCE_RUN_SIZE - offset);
    expect(sourceRuns(prefix + glyph + '\tz')).toEqual([prefix, glyph + '\tz']);
  }
});

it('preserves an oversized single grapheme as its own source run', () => {
  const glyph = 'a' + '\u0301'.repeat(SOURCE_RUN_SIZE * 2);
  expect(sourceRuns('before' + glyph + ' after')).toEqual(['before', glyph, ' after']);
});

it('measures a late source column and a Find range across runs in one original line', async () => {
  const measured: string[] = [];
  const path = 'src/long.rs';
  const left = 'w'.repeat(SOURCE_RUN_SIZE - 4) + 'stop';
  const prefix = left + 'here\t' + ' '.repeat(96000 - left.length - 5);
  const line = prefix + '🦊z';
  const content = 'start\r\n' + line + '\r\nlast';
  bridge.read.mockResolvedValueOnce({ ...source(path), content, size: new TextEncoder().encode(content).length });
  await withSourceSearch(async () => {
    await mount('[Tail](src/long.rs#L2C96001)');
    await activate(link);
    const rows = container.querySelectorAll('.file-viewer-line .file-viewer-text');
    expect(Array.from(rows, row => row.textContent)).toEqual(['start', line, 'last']);
    expect(rows[0].childElementCount).toBe(0);
    const chunks = [...rows[1].children];
    expect(chunks).toHaveLength(Math.ceil(line.length / SOURCE_RUN_SIZE));
    expect(chunks.every(part => part.textContent!.length <= SOURCE_RUN_SIZE)).toBe(true);
    expect(measured).toContain('🦊');
    expect(linkedLabel()).toBe('Line 2, column 96001 highlighted');
    await activate('.file-find-toggle');
    await localInput(sourceQuery()!, 'stophere');
    expect(sourceOrdinal()).toBe('1 of 1');
    expect(measured).toContain('stophere');
    await activate('.file-wrap-toggle');
    expect(container.querySelector('[data-line="2"] .file-viewer-text')).toBe(rows[1]);
    expect(rows[1].firstElementChild).toBe(chunks[0]);
    expect(rows[1].textContent).toBe(line);
    expect(container.querySelector('.file-viewer-line[data-selected], .composer-quote')).toBeNull();
    await localKey(sourceQuery()!, 'Escape');
    const selection = document.getSelection()!;
    await act(async () => {
      selection.setBaseAndExtent(chunks[1].firstChild!, 4, chunks[0].firstChild!, left.length - 4);
      document.dispatchEvent(new Event('selectionchange'));
    });
    await activate('.file-wrap-toggle');
    expect(selection.toString()).toBe('stophere');
    expect(selection.anchorNode).toBe(chunks[1].firstChild);
    expect(selection.focusNode).toBe(chunks[0].firstChild);
    expect(container.querySelector('.file-viewer-line[data-selected]')?.getAttribute('data-line')).toBe('2');
    expect(container.querySelector('.composer-quote, [data-source-editor]')).toBeNull();
    expect(bridge.read).toHaveBeenCalledExactlyOnceWith(path);
  }, range => { measured.push(range.toString()); });
});

it('keeps exact source and keyboard positions across a grouped file boundary', { timeout: 30_000 }, async () => {
  const path = 'src/grouped.rs';
  const content = 'first\n' + 'x\n'.repeat(8190) + 'a🦊\r\nneedle\nlast';
  const measured: string[] = [];
  bridge.read.mockResolvedValueOnce({ ...source(path), content, size: new TextEncoder().encode(content).length });
  await withSourceSearch(async () => {
    await mount('[Column](src/grouped.rs#L8192C3)');
    await activate(link);
    const code = container.querySelector<HTMLElement>('.file-viewer-code')!;
    const first = sourceRow(code, 8192)!;
    const next = sourceRow(code, 8193)!;
    expect(first.querySelector('code')?.textContent).toBe('a🦊');
    expect(document.activeElement).toBe(first.querySelector('button'));
    expect(measured).toContain('🦊');
    expect(linkedLabel()).toBe('Line 8192, column 3 highlighted');
    expect(container.querySelector('.file-keep-source')).toBeNull();
    await localKey(document.activeElement as HTMLElement, 'ArrowDown', { shiftKey: true });
    expect(document.activeElement).toBe(next.querySelector('button'));
    expect(next.querySelector('button')?.getAttribute('tabindex')).toBe('0');
    expect(first.dataset.selected).toBe('true');
    expect(next.dataset.selected).toBe('true');
    expect(container.querySelector('.file-context-bar')?.textContent).toContain('Lines 8192–8193');
    await activate('.file-wrap-toggle');
    expect(code.classList.contains('is-wrapped')).toBe(true);
    const groups = code.querySelectorAll('[data-source-first]');
    expect(groups).toHaveLength(65);
    expect(groups[63].childElementCount).toBe(128);
    expect(groups[64].childElementCount).toBe(2);
    expect(sourceRow(code, 8192)).toBe(first);
    expect(sourceRow(code, 8193)).toBe(next);
    expect(sourceRow(code, 8194)?.querySelector('code')?.textContent).toBe('last');
    expect(sourceRow(code, 8195)).toBeNull();
    await activate('.file-find-toggle');
    await localInput(sourceQuery()!, 'needle');
    expect(sourceOrdinal()).toBe('1 of 1');
    expect(measured).toContain('needle');
    await localKey(sourceQuery()!, 'Escape');
    await act(async () => {
      document.getSelection()!.setBaseAndExtent(next.querySelector('code')!.firstChild!, 2,
        first.querySelector('code')!.firstChild!, 1);
      document.dispatchEvent(new Event('selectionchange'));
    });
    expect(document.getSelection()?.anchorNode).toBe(next.querySelector('code')!.firstChild);
    expect(document.getSelection()?.focusNode).toBe(first.querySelector('code')!.firstChild);
    expect(container.querySelector('.file-context-bar')?.textContent).toContain('Lines 8192–8193');
    expect(bridge.read).toHaveBeenCalledExactlyOnceWith(path);
    expect(container.querySelector('.composer-quote, [data-source-editor]')).toBeNull();
  }, range => { measured.push(range.toString()); });
});

it('measures complete offscreen text runs and opens only the current Find destination', async () => {
  const path = 'src/large.rs';
  const rows = Array.from({ length: 12_500 }, (_, i) => i % 17 ? 'line ' + (i + 1) : '');
  rows[3] = 'first needle';
  rows[5199] = '\t🦊 needle';
  rows[9842] = 'last needle';
  rows[7219] = 'w'.repeat(SOURCE_RUN_SIZE + 1);
  const content = rows.join('\r\n');
  const measured: string[] = [];
  bridge.read.mockResolvedValueOnce({ ...source(path), content, size: new TextEncoder().encode(content).length });
  await withSourceSearch(async () => {
    await mount('[Large](src/large.rs#L4)');
    await activate(link);
    const code = container.querySelector<HTMLElement>('.file-viewer-code')!;
    expect(code.querySelectorAll('button.file-viewer-ln').length).toBeLessThan(SOURCE_GROUP_SIZE * 6);
    expect(Array.from(code.querySelectorAll('code'), cell => cell.textContent).join('\n')).toBe(rows.join('\n'));
    expect(sourceRow(code, 5200)).toBeNull();
    expect(sourceRow(code, 7220)?.querySelectorAll('code span')).toHaveLength(2);
    expect(sourceRunRange(code, { line: 5200, start: 1, end: 3 })?.toString()).toBe('🦊');
    expect(sourceRunRange(code, { line: 5200, start: 4, end: 11 })).toBeNull();
    expect(sourceRunRange(code, { line: 5200, start: -1, end: 1 })).toBeNull();
    expect(sourceRunRange(code, { line: 4, start: 0, end: 1 })).toBeNull();
    await activate('.file-find-toggle');
    await localInput(sourceQuery()!, 'needle');
    expect(sourceOrdinal()).toBe('1 of 3');
    expect(code.querySelectorAll('[data-file-match]')).toHaveLength(3);
    expect(measured.length).toBeGreaterThanOrEqual(3);
    expect(measured.every(match => match === 'needle')).toBe(true);
    expect(sourceRow(code, 5200)).toBeNull();
    await localKey(sourceQuery()!, 'Enter');
    expect(sourceOrdinal()).toBe('2 of 3');
    expect(document.activeElement).toBe(sourceQuery());
    expect(sourceRow(code, 5200)?.querySelector('code')?.textContent).toBe('\t🦊 needle');
    expect(sourceRow(code, 9843)).toBeNull();
    await localKey(sourceQuery()!, 'Enter');
    expect(sourceOrdinal()).toBe('3 of 3');
    expect(sourceRow(code, 9843)?.querySelector('code')?.textContent).toBe('last needle');
    expect(sourceRow(code, 5200)).toBeNull();
    expect(bridge.read).toHaveBeenCalledExactlyOnceWith(path);
    expect(container.querySelector('[data-selected].file-viewer-line, .composer-quote')).toBeNull();
  }, range => { measured.push(range.toString()); });
});

it('pages the focused source line across groups and reveals a repeated boundary after scrolling away', async () => {
  const path = 'src/pages.rs';
  const content = 'x\n'.repeat(32_000);
  bridge.read.mockResolvedValueOnce({ ...source(path), content, size: content.length });
  await mount('[Pages](src/pages.rs#L4223)');
  await activate(link);
  const code = container.querySelector<HTMLElement>('.file-viewer-code')!;
  const button = (n: number) => sourceRow(code, n)!.querySelector('button')!;
  expect(document.activeElement).toBe(button(4223));
  const move = async (key: string, n: number) => {
    expect(await localKey(document.activeElement as HTMLElement, key)).toBe(true);
    expect(document.activeElement).toBe(button(n));
    expect(button(n).tabIndex).toBe(0);
    expect(code.querySelectorAll('button[tabindex="0"]')).toHaveLength(1);
    expect(button(n).getAttribute('aria-keyshortcuts')).toContain('PageUp PageDown');
  };
  await move('PageDown', 4243);
  await move('PageUp', 4223);
  await move('Home', 1);
  await move('PageUp', 1);
  await move('End', 32_000);
  await move('PageDown', 32_000);
  code.parentElement!.scrollTop = 0;
  button(32_000).scrollIntoView = vi.fn();
  await move('End', 32_000);
  expect(button(32_000).scrollIntoView).toHaveBeenCalledExactlyOnceWith({
    block: 'nearest', inline: 'nearest', behavior: 'instant',
  });
  expect(code.querySelector('[data-selected]')).toBeNull();
  expect(container.querySelector('.composer-quote, [data-source-editor]')).toBeNull();
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(path);
});

it('keeps the exact scroller and drag endpoints while changing live source groups', async () => {
  const path = 'src/scroll.rs';
  const content = 'a\n'.repeat(31_999) + 'b';
  bridge.read.mockResolvedValueOnce({ ...source(path), content, size: content.length });
  await mount('[Scroll](src/scroll.rs#L3)');
  await activate(link);
  const code = container.querySelector<HTMLElement>('.file-viewer-code')!;
  const scroll = code.parentElement!;
  const groups = Array.from(code.querySelectorAll<HTMLElement>('[data-source-first]'));
  const height = 20 * SOURCE_GROUP_SIZE;
  let top = 0;
  scroll.getBoundingClientRect = () => new DOMRect(0, 0, 600, 300);
  groups.forEach((group, index) => {
    group.getBoundingClientRect = () => new DOMRect(0, height * index - top, 600, height);
  });
  const group = groups[33];
  // Simulate WebKit adjusting scrollTop while React swaps a compact group
  // for actual rows, despite no change in the group's rendered height.
  let expanded = false;
  Object.defineProperty(scroll, 'scrollTop', {
    configurable: true,
    get() {
      if (!expanded && group.childElementCount === SOURCE_GROUP_SIZE) {
        top += height * 2;
        expanded = true;
      }
      return top;
    },
    set(next: number) { top = next; },
  });
  const move = async (index: number) => {
    const target = index * height + 7;
    await act(async () => {
      scroll.scrollTop = target;
      scroll.dispatchEvent(new Event('scroll'));
      await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
    });
    expect(scroll.scrollTop).toBe(target);
  };
  await move(33);
  expect(expanded).toBe(true);
  const head = sourceRow(code, 33 * SOURCE_GROUP_SIZE + 3)!;
  const start = head.querySelector('code')!.firstChild!;
  const selection = document.getSelection()!;
  await act(async () => {
    start.parentElement!.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true }));
    selection.setBaseAndExtent(start, 0, start, 0);
  });
  await move(147);
  expect(head.isConnected).toBe(true);
  const tail = sourceRow(code, 147 * SOURCE_GROUP_SIZE + 8)!;
  const finish = tail.querySelector('code')!.firstChild!;
  await act(async () => {
    selection.setBaseAndExtent(finish, 1, start, 0);
    document.dispatchEvent(new Event('selectionchange'));
    window.dispatchEvent(new Event('pointerup'));
  });
  await move(91);
  expect(selection.anchorNode).toBe(finish);
  expect(selection.focusNode).toBe(start);
  expect(head.dataset.selected).toBe('true');
  expect(tail.dataset.selected).toBe('true');
  expect(sourceRow(code, 91 * SOURCE_GROUP_SIZE + 1)?.dataset.selected).toBe('true');
  expect(sourceRow(code, 54 * SOURCE_GROUP_SIZE + 1)).toBeNull();
  expect(code.querySelectorAll('button.file-viewer-ln').length).toBeLessThan(SOURCE_GROUP_SIZE * 10);
  expect(container.querySelector('.file-context-bar')?.textContent).toContain('Select up to 12,000 characters');
  expect(container.querySelector('.composer-quote, [data-source-editor]')).toBeNull();
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(path);
});

it('keeps read-only native source endpoints when leaving wrap, never across a replaced snapshot',
  { timeout: 30_000 }, async () => {
    const { FileSource } = await import('../components/FileSource');
    const content = 'row\n'.repeat(8_300);
    const file = { ...source('src/readonly.rs'), content, size: content.length };
    await act(async () => root.render(createElement(FileSource, { file, wrapLines: true })));
    const code = container.querySelector<HTMLElement>('.file-viewer-code')!;
    const scroll = code.parentElement!;
    scroll.getBoundingClientRect = () => new DOMRect(0, 0, 600, 300);
    code.querySelectorAll<HTMLElement>('[data-source-first]').forEach((group, i) => {
      const height = SOURCE_GROUP_SIZE * 20;
      group.getBoundingClientRect = () => new DOMRect(0, i * height, 600, height);
    });
    const start = sourceRow(code, 4131)!.querySelector('code')!.firstChild!;
    const finish = sourceRow(code, 5334)!.querySelector('code')!.firstChild!;
    const selection = document.getSelection()!;
    await act(async () => {
      selection.setBaseAndExtent(finish, 2, start, 0);
      document.dispatchEvent(new Event('selectionchange'));
      await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
    });
    await act(async () => root.render(createElement(FileSource, { file, wrapLines: false })));
    expect(sourceRow(code, 5000)).toBeNull();
    expect(selection.anchorNode).toBe(finish);
    expect(selection.anchorOffset).toBe(2);
    expect(selection.focusNode).toBe(start);
    expect(selection.focusOffset).toBe(0);
    expect(code.querySelector('[data-selected], button')).toBeNull();
    await act(async () => root.render(createElement(FileSource, { file: source(file.path) })));
    expect(start.isConnected || finish.isConnected).toBe(false);
    expect(container.querySelector('[data-source-first], .file-context-bar')).toBeNull();
    expect(bridge.read).not.toHaveBeenCalled();
  });

it('never accepts an overlay, a moved group or a mismatched displayed number as a source row', () => {
  const code = document.createElement('div');
  const row = document.createElement('div');
  row.className = 'file-viewer-line';
  row.dataset.line = '1';
  code.append(row);
  expect(sourceRow(code, 1)).toBe(row);
  expect(sourceRow(code, 0)).toBeNull();
  expect(sourceRow(code, 1.1)).toBeNull();
  const group = document.createElement('div');
  group.dataset.sourceFirst = '1';
  group.append(row);
  const overlay = document.createElement('div');
  overlay.className = 'file-find-highlights';
  code.append(group, overlay);
  expect(sourceRow(code, 1)).toBe(row);
  expect(sourceRow(code, 129)).toBeNull();
  group.dataset.sourceFirst = '129';
  expect(sourceRow(code, 1)).toBeNull();
  group.dataset.sourceFirst = '1';
  row.dataset.line = '129';
  expect(sourceRow(code, 1)).toBeNull();
  expect(sourceRow(code, 129)).toBeNull();
});

it('routes a relative Markdown source point but never targets a clipped line or column', async () => {
  await openGuide('[Source](../src/points.rs#L2C2)');
  const path = 'src/points.rs';
  bridge.read.mockResolvedValueOnce({ ...source(path), content: 'first\nthi', truncated: true });
  await activate(previewLink);
  expect(bridge.read).toHaveBeenLastCalledWith(path);
  expect(container.querySelector('[data-line="2"]')?.textContent).toContain('thi');
  expect(container.querySelector('[data-jump], [data-file-match], .composer-quote')).toBeNull();
  expect(container.querySelector('.file-viewer-code')?.getAttribute('aria-description')).toBeNull();
  expect(bridge.external).not.toHaveBeenCalled();
});

it('jumps to a complete line with an unavailable column without selecting a nearby character', async () => {
  await openGuide('[Source](../src/points.rs#L2C9)');
  await activate(previewLink);
  expect(container.querySelector('.file-viewer-code')?.getAttribute('aria-description')).toBe('Line 2, column 9 unavailable');
  expect(document.activeElement).toBe(container.querySelector('[data-line="2"] button'));
  expect(container.querySelector('[data-file-match], [data-selected].file-viewer-line, .composer-quote')).toBeNull();
  expect(bridge.read).toHaveBeenLastCalledWith('src/points.rs');
});

it('opens a local reply at a decoded heading without adding the fragment to the read or saved tab', async () => {
  const file = markdown('docs/guide #2.md', 'Introduction\n\n### ÜBER *前端*!\n\nMore');
  const hash = window.location.hash;
  bridge.read.mockResolvedValueOnce(file);
  await mount('[**Guide**](file:///work/demo/docs/guide%20%232.md#%C3%9CBER%20%E5%89%8D%E7%AB%AF)');
  expect(bridge.read).not.toHaveBeenCalled();
  expect(container.querySelector(link)?.getAttribute('title')).toBe('Open docs/guide #2.md at heading ÜBER 前端');
  expect((await activate(link + ' strong')).defaultPrevented).toBe(true);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(file.path);
  expect(container.querySelector('.file-tab-label[aria-selected=true]')?.getAttribute('aria-label')).toBe(file.path);
  expect(container.querySelector(preview + ' h3')).not.toBeNull();
  expect(document.activeElement).toBe(container.querySelector(preview + ' h3'));
  expect(window.location.hash).toBe(hash);
  expect(bridge.external).not.toHaveBeenCalled();
  expect(window.open).not.toHaveBeenCalled();
});

it('restores the visible Markdown block on a fresh read without taking focus or overriding a heading', async () => {
  await mount('[Guide](src/help.md) [Beginning](src/help.md#first)');
  vi.stubGlobal('__TAURI_INTERNALS__', { metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } } });
  const text = '# First\n\nEarlier words\n\n## Second\n\nMore text';
  const guide = { ...markdown('src/help.md', text), size: text.length, copy_ticket: snapshotTicket };
  bridge.read.mockImplementation(async () => ({ ...guide }));
  const view = () => container.querySelector<HTMLElement>('.file-preview-scroll')!;
  let height = 100;
  const original = HTMLElement.prototype.getBoundingClientRect;
  const measure = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function(this: HTMLElement) {
    if (this.matches('.file-preview-scroll')) return new DOMRect(0, 0, 500, 140);
    if (!this.matches('[data-markdown-preview] .md-body > *')) return original.call(this);
    const index = Array.from(this.parentElement!.children).indexOf(this);
    return new DOMRect(0, height * index - view().scrollTop, 500, height);
  });
  try {
    await activate(link);
    view().scrollTop = 208;
    await activate('.file-viewer-close');
    height = 160;
    await activate(link);
    expect(view().scrollTop).toBe(328);
    expect(document.activeElement).toBe(container.querySelector('.file-tabs [aria-selected=true]'));
    await activate('.file-find-toggle');
    view().scrollTop = 190;
    await activate('.file-find-bar .find-close');
    expect(view().scrollTop).toBe(190);
    await activate('.file-viewer-close');
    await activate(link + '[data-reply-link$="#first"]');
    expect(view().scrollTop).toBe(0);
    expect(document.activeElement).toBe(view().querySelector('h1'));
    view().scrollTop = 332;
    await activate('.file-viewer-close');
    bridge.read.mockResolvedValueOnce({ ...guide, mtime_ms: 13 });
    await activate(link);
    expect(view().scrollTop).toBe(0);
    expect(bridge.read.mock.calls).toEqual(Array.from({ length: 4 }, () => ['src/help.md']));
  } finally {
    measure.mockRestore();
  }
});

it('retains the source jump for Markdown line links and opens a second reply at the requested duplicate', async () => {
  const guide = markdown('docs/guide.md', '# Usage\n\nBody\n\n## Usage');
  await mount('[Lines](docs/guide.md#L3-L4) [Again](docs/guide.md#usage-1)');
  bridge.read.mockResolvedValueOnce(guide).mockResolvedValueOnce(guide);
  await activate(link);
  expect(container.querySelector('.file-viewer-line[data-jump]')?.textContent).toContain('Body');
  await activate('button[aria-label="Close file viewer"]');
  await activate(link + '[data-reply-link$="usage-1"]');
  expect(document.activeElement).toBe(container.querySelector(preview + ' h2'));
  expect(bridge.read.mock.calls).toEqual([['docs/guide.md'], ['docs/guide.md']]);
});

it('keeps inactive reply anchors inert when tampered, middle-clicked or delivered after a workspace switch', async () => {
  let finish!: (file: WorkspaceFileContent) => void;
  bridge.read.mockReturnValueOnce(new Promise<WorkspaceFileContent>((resolve) => { finish = resolve; }));
  await mount('[Open](docs/guide.md#usage) [Other](file://remote/work/demo/guide.md#usage) [Binary](out.pdf#usage)');
  expect(container.querySelectorAll(link)).toHaveLength(1);
  expect((await activate(link, 'auxclick', { button: 1 })).defaultPrevented).toBe(true);
  const anchor = container.querySelector(link)!;
  anchor.setAttribute('data-reply-link', '../docs/guide.md#usage');
  expect((await activate(link)).defaultPrevented).toBe(true);
  expect(bridge.read).not.toHaveBeenCalled();
  anchor.setAttribute('data-reply-link', 'docs/guide.md#usage');
  await activate(link);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith('docs/guide.md');
  const next = session({ id: SESSION_ID_2 });
  displayed = snapshot({ workspace_path: '/work/next', session: next, sessions: [next] });
  await act(async () => bridge.agent?.({
    payload: { type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 },
  }));
  await act(async () => finish(markdown('docs/guide.md', '# Usage\n\nStale reply result')));
  expect(container.querySelector('.file-viewer-layer')).toBeNull();
  expect(container.textContent).not.toContain('Stale reply result');
  expect(bridge.external).not.toHaveBeenCalled();
});

it('moves within the displayed preview, including colliding duplicate names, without a second read or global ID', async () => {
  const hash = window.location.hash;
  await openGuide('[**Jump**](#usage-2) [Unicode](./guide.md#%C3%9CBER%20%E5%89%8D%E7%AB%AF) [Miss](#absent)\n\n' +
    '# Usage\n\n## Usage-1\n\n~~~md\n# Usage\n~~~\n\n### **Usage**\n\nÜBER 前端!\n---');
  const viewer = container.querySelector<HTMLElement>('.file-preview-scroll')!;
  const duplicate = viewer.querySelector<HTMLElement>('h3')!;
  const unicode = viewer.querySelectorAll('h2')[1];
  const outside = document.createElement('h3');
  outside.id = 'usage-2';
  outside.textContent = 'Usage';
  container.prepend(outside);
  vi.spyOn(duplicate, 'getBoundingClientRect').mockReturnValue({ top: 524 } as DOMRect);
  expect((await activate(previewLink + ' strong')).defaultPrevented).toBe(true);
  expect(viewer.scrollTop).toBe(500);
  expect(document.activeElement).toBe(duplicate);
  expect(duplicate.hasAttribute('id')).toBe(false);
  await activate(preview + ' a[href^="./guide"]');
  expect(document.activeElement).toBe(unicode);
  await activate(preview + ' a[href="#absent"]');
  expect(document.activeElement).toBe(unicode);
  expect(window.location.hash).toBe(hash);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith('docs/guide.md');
  expect(bridge.external).not.toHaveBeenCalled();
  expect(window.open).not.toHaveBeenCalled();
});

it('opens an encoded relative document at a rendered heading even after its tab was saved in Source mode', async () => {
  const linkText = '[Details](../notes/plan%20%232.md?raw=1#Unique%20%C3%A9tape)';
  const plan = markdown('notes/plan #2.md', 'Intro\n\n### Unique *étape*');
  await openGuide(linkText);
  bridge.read.mockResolvedValueOnce(plan);
  await activate(previewLink);
  expect(bridge.read).toHaveBeenLastCalledWith(plan.path);
  expect(document.activeElement).toBe(container.querySelector(preview + ' h3'));
  await activate('.file-viewer-mode button:last-child');
  expect(container.querySelector('.file-viewer-line')).not.toBeNull();
  bridge.read.mockResolvedValueOnce(markdown('docs/guide.md', linkText));
  await activate('.file-tab-label[aria-label="docs/guide.md"]');
  bridge.read.mockResolvedValueOnce({ ...plan });
  await activate(previewLink);
  expect(document.activeElement).toBe(container.querySelector(preview + ' h3'));
  expect(document.activeElement?.textContent).toBe('Unique étape');
  expect(JSON.stringify(localStorage)).not.toContain('Unique');
  expect(bridge.read).toHaveBeenCalledTimes(4);
  expect(bridge.external).not.toHaveBeenCalled();
});

it.each(['#L3', 'other.rs#L3-L4'])('keeps source navigation for %s', async (href) => {
  await openGuide('[Line](' + href + ')\n\ntarget');
  if (href.startsWith('#')) {
    bridge.read.mockResolvedValueOnce(markdown('docs/guide.md', '[Line](#L3)\n\ntarget'));
  }
  await activate(previewLink);
  expect(bridge.read).toHaveBeenLastCalledWith(href.startsWith('#') ? 'docs/guide.md' : 'docs/other.rs');
  expect(container.querySelector('.file-viewer-line[data-jump]')?.textContent)
    .toContain(href.startsWith('#') ? 'target' : 'three');
  expect(container.querySelector(preview)).toBeNull();
});

it('repeats the same source jump after switching back to rendered Markdown', async () => {
  const text = '[Line](#L3)\n\ntarget';
  await openGuide(text);
  bridge.read.mockResolvedValue(markdown('docs/guide.md', text));
  await activate(previewLink);
  expect(container.querySelector('.file-viewer-line[data-jump]')?.textContent).toContain('target');
  await activate('[data-file-view-mode="preview"]');
  await activate(previewLink);
  expect(container.querySelector('.file-viewer-line[data-jump]')?.textContent).toContain('target');
});

it('keeps plain text in Source mode and consumes unsafe or middle clicks without a browser fallback', async () => {
  await openGuide('[Text](notes.txt#target)');
  expect((await activate(previewLink, 'auxclick', { button: 1 })).defaultPrevented).toBe(true);
  const anchor = container.querySelector(previewLink)!;
  for (const href of ['../../outside.md#fragment', 'javascript:alert(1)', 'file:///outside.md', '%2Fetc#inside']) {
    anchor.setAttribute('href', href);
    expect((await activate(previewLink)).defaultPrevented).toBe(true);
  }
  expect(bridge.read).toHaveBeenCalledTimes(1);
  anchor.setAttribute('href', 'notes.txt#target');
  bridge.read.mockResolvedValueOnce({ ...source('docs/notes.txt'), extension: 'txt', content: '# Target' });
  await activate(previewLink);
  expect(container.querySelector('.file-viewer-line')?.textContent).toContain('# Target');
  expect(container.querySelector('.file-viewer-line[data-jump]')).toBeNull();
  expect(container.querySelector(preview)).toBeNull();
  expect(bridge.external).not.toHaveBeenCalled();
  expect(window.open).not.toHaveBeenCalled();
});

it('binds heading seeks to a winning read, ignoring late results and same-tick clicks after tab switches', async () => {
  let finish!: (file: WorkspaceFileContent) => void;
  const guide = markdown('docs/guide.md', '[Next](next.md#target)');
  await openGuide(guide.content);
  bridge.read.mockReturnValueOnce(new Promise<WorkspaceFileContent>((resolve) => { finish = resolve; }));
  await activate(previewLink);
  bridge.read.mockResolvedValueOnce(guide);
  await activate('.file-tab-label[aria-label="docs/guide.md"]');
  await act(async () => finish(markdown('docs/next.md', '# Target\n\nLate output')));
  expect(container.textContent).not.toContain('Late output');
  expect(document.activeElement).not.toBe(container.querySelector(preview + ' h1'));
  const old = container.querySelector<HTMLElement>(previewLink)!;
  bridge.read.mockResolvedValueOnce(markdown('docs/next.md', '# Target'));
  await act(async () => {
    container.querySelector<HTMLElement>('.file-tab-label[aria-label="docs/next.md"]')!.click();
    old.click();
  });
  expect(bridge.read).toHaveBeenCalledTimes(4);
  expect(container.querySelector(preview + ' h1')).not.toBeNull();
  expect(document.activeElement).not.toBe(container.querySelector(preview + ' h1'));
});

it.each(['#L2', '#L2-L3'])('leaves an incomplete start line visible but never focuses or marks it (%s)', async ref => {
  const clipped = { ...source('src/clipped.rs'), content: 'first\npartial', size: 1024 * 1024, truncated: true };
  bridge.read.mockResolvedValue(clipped);
  await mount('[Source](src/clipped.rs' + ref + ')');
  await activate(link);
  expect(container.querySelector('.file-viewer-code')?.textContent).toContain('partial');
  expect(container.textContent).toContain('Line 2 is incomplete in this preview.');
  expect(container.querySelector('[data-jump], [data-jump-range], [data-selected].file-viewer-line')).toBeNull();
  expect(document.activeElement?.closest('.file-viewer-line')).toBeNull();
  expect(container.querySelector('[data-line="1"] button')?.getAttribute('tabindex')).toBe('0');
  expect(container.querySelector('[data-line="2"] button')?.getAttribute('tabindex')).toBe('-1');
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(clipped.path);
});

it('allows complete lines up to the last newline of a capped preview', async () => {
  const clipped = { ...source('src/clipped.rs'), content: 'first\r\ncomplete\r\n', size: 1024 * 1024, truncated: true };
  bridge.read.mockResolvedValue(clipped);
  await mount('[Source](src/clipped.rs#L2-L3)');
  await activate(link);
  expect(document.activeElement).toBe(container.querySelector('[data-line="2"] button'));
  expect(container.querySelector('[data-jump]')?.textContent).toContain('complete');
  expect(container.querySelectorAll('[data-jump-range]')).toHaveLength(1);
  expect(container.textContent).toContain('Line 2 highlighted (requested through 3)');
});

it.each(['initial read', 'refresh'])('does not replay an old source range on retry after a failed %s', async failure => {
  const path = 'src/replaced.rs';
  if (failure === 'refresh') bridge.read.mockResolvedValueOnce(source(path));
  bridge.read.mockRejectedValueOnce(new Error('unavailable'))
    .mockResolvedValueOnce({ ...source(path), content: 'aaa\nbbb\nother\n' });
  await mount('[Source](src/replaced.rs#L2-L3)');
  await activate(link);
  if (failure === 'refresh') {
    expect(container.querySelectorAll('[data-jump-range]')).toHaveLength(2);
    await activate('[data-line="1"] button');
    await activate('[data-refresh-file]');
  }
  await activate('.file-viewer-message.is-error button');
  expect(container.querySelector('.file-viewer-code')?.textContent).toContain('other');
  expect(container.querySelector('[data-jump], [data-jump-range], [data-selected].file-viewer-line')).toBeNull();
  expect(document.activeElement?.closest('.file-viewer-line')).toBeNull();
  expect(bridge.read.mock.calls).toEqual(Array(failure === 'refresh' ? 3 : 2).fill([path]));
});

const sourceEditor = '[data-source-editor] textarea';
const saveComment = '[data-source-editor] .button-primary';
const commentText = 'Unsaved source note 👩🏽‍💻';
const draftFile = markdown('docs/notes.md', '# Heading\none\n');

async function settleCommentFingerprint(action: () => Promise<unknown>) {
  const digest = vi.spyOn(crypto.subtle, 'digest');
  try {
    await action();
    await act(async () => { await Promise.all(digest.mock.results.map(result => result.value)); });
  } finally {
    digest.mockRestore();
  }
}

const sourceTabA = '.file-tab-label[aria-label="src/sample.rs"]';
const sourceTabB = '.file-tab-label[aria-label="src/b.rs"]';
const sourceQuery = () => container.querySelector<HTMLInputElement>('.file-find-bar input');
const sourceOrdinal = () => container.querySelector('.file-find-bar .find-status')?.textContent;

const linkedRows = () => Array.from(container.querySelectorAll<HTMLElement>('[data-jump-range]'), row => row.dataset.line);
const linkedLabel = () => container.querySelector('.file-viewer-code')?.getAttribute('aria-description');

async function linkedSourceTabs() {
  displayed = snapshot({ workspace_path: '/work/demo', messages: [
    userMessage('user', 'Read two lines'),
    assistantMessage('request', [toolCallPart('call', 'read', { path: 'src/sample.rs', offset: 2, limit: 2 })]),
    toolMessage('result', [toolResultPart('call', 'read', '2: two\n3: three')]),
    assistantMessage('reply', [textPart('[Second](src/b.rs)')]),
  ] });
  await act(async () => root.render(createElement(App)));
  vi.stubGlobal('__TAURI_INTERNALS__', { metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } } });
  bridge.read.mockImplementation(async (path: string) => ({ ...source(path), copy_ticket: snapshotTicket }));
  await activate(link);
  await activate('.file-viewer-close');
  bridge.read.mockResolvedValueOnce(source('src/sample.rs'));
  await activate('.tool-summary-toggle');
  await settleCommentFingerprint(() => activate('.tool-open-file'));
  expect(linkedRows()).toEqual(['2', '3']);
  expect(document.activeElement).toBe(container.querySelector('[data-line="2"] button'));
}

// JSDOM cannot originate a native Copy command. Call the currently mounted
// document listeners with a private event double and an in-memory data sink.
function sourceCopyFixture() {
  const add = vi.spyOn(document, 'addEventListener');
  const remove = vi.spyOn(document, 'removeEventListener');
  onTestFinished(() => { add.mockRestore(); remove.mockRestore(); });
  return (overrides: Partial<ClipboardEvent> = {}) => {
    const setData = vi.fn();
    const preventDefault = vi.fn();
    const event = {
      target: document.activeElement, isTrusted: true, cancelable: true, defaultPrevented: false,
      clipboardData: { setData }, preventDefault, ...overrides,
    } as ClipboardEvent;
    const detached = new Set(remove.mock.calls.filter(([name]) => name === 'copy').map(([, fn]) => fn));
    for (const [name, listener] of add.mock.calls) {
      if (name === 'copy' && typeof listener === 'function' && !detached.has(listener)) listener.call(document, event);
    }
    expect(preventDefault).toHaveBeenCalledTimes(setData.mock.calls.length);
    return setData.mock.calls;
  };
}

async function sourceCopyRows(content = 'one\ntwo\nthree\n', truncated = false) {
  const copy = sourceCopyFixture();
  bridge.read.mockResolvedValueOnce({ ...source(snapPath), content, truncated, size: new TextEncoder().encode(content).length });
  await mount('[Lines](src/lines.rs#L1-L2)');
  await activate(link);
  const frame = container.querySelector<HTMLElement>('.file-viewer-code-wrap')!;
  frame.getBoundingClientRect = () => new DOMRect(0, 0, 420, 200);
  const rows = Array.from(frame.querySelectorAll<HTMLButtonElement>('button.file-viewer-ln'));
  rows.forEach((button, i) => { button.getBoundingClientRect = () => new DOMRect(5, i * 20, 28, 18); });
  return { rows, copy };
}

// jsdom does not create trusted WebView shortcuts. Exercise the listeners
// installed on the exact source element without trusting a synthetic event.
function sourceKeyFixture() {
  const add = vi.spyOn(HTMLDivElement.prototype, 'addEventListener');
  const remove = vi.spyOn(HTMLDivElement.prototype, 'removeEventListener');
  onTestFinished(() => { add.mockRestore(); remove.mockRestore(); hideContextMenu(); });
  return async (code: HTMLElement, key: string, init: Partial<KeyboardEvent> = {}) => {
    const preventDefault = vi.fn();
    const event = {
      key, target: document.activeElement, metaKey: false, ctrlKey: false, isTrusted: true,
      preventDefault, stopPropagation: vi.fn(), getModifierState: () => false, ...init,
    } as KeyboardEvent;
    await act(async () => {
      const detached = new Set(remove.mock.calls.map(([, listener]) => listener));
      add.mock.calls.forEach(([type, listener], i) => {
        if (type === 'keydown' && add.mock.contexts[i] === code && typeof listener === 'function' &&
            !detached.has(listener)) listener.call(code, event);
      });
      document.dispatchEvent(new Event('selectionchange'));
    });
    return preventDefault.mock.calls.length;
  };
}

it.each(['metaKey', 'ctrlKey'] as const)('keeps %s Select All inside source and copies original line endings', async modifier => {
  const key = sourceKeyFixture();
  const content = 'one 🦊\r\n\r\n\tthree \n';
  const { rows, copy } = await sourceCopyRows(content);
  const code = rows[0].closest<HTMLElement>('.file-viewer-code')!;
  rows[0].focus();
  expect(await key(code, 'a', { [modifier]: true })).toBe(1);
  expect(sourceTextSelection(code, ['one 🦊', '', '\tthree '])?.full).toBe(true);
  expect(copy()).toEqual([['text/plain', content]]);
  expect(copy({ target: rows[0].nextElementSibling!.firstChild })).toEqual([['text/plain', content]]);
  expect(copy({ target: rows[1].nextElementSibling!.firstChild })).toEqual([]);
  expect(copy({ isTrusted: false })).toEqual([]);
  expect(copy({ target: rows[1] })).toEqual([]);
  const selection = document.getSelection()!;
  await act(async () => {
    selection.selectAllChildren(rows[2].nextElementSibling!);
    document.dispatchEvent(new Event('selectionchange'));
  });
  expect(copy()).toEqual([]);
  expect(container.querySelector('.composer-quote, [data-source-editor]')).toBeNull();
  expect(bridge.read).toHaveBeenCalledOnce();
});

it('offers only the loaded selection in a clipped source, with no full-copy or quote authority', async () => {
  const key = sourceKeyFixture();
  const { rows, copy } = await sourceCopyRows('first\r\npartial', true);
  const code = rows[0].closest<HTMLElement>('.file-viewer-code')!;
  rows[0].focus();
  for (const init of [{ isComposing: true }, { shiftKey: true }, { altKey: true }, { metaKey: true }]) {
    expect(await key(code, 'a', { ctrlKey: true, ...init })).toBe(0);
  }
  expect(await key(code, 'a', { ctrlKey: true })).toBe(1);
  expect(sourceTextSelection(code, ['first', 'partial'])?.full).toBe(true);
  expect(copy()).toEqual([]);
  expect(container.querySelector('.file-context-bar')?.textContent).toContain('incomplete');
  expect(container.querySelector<HTMLButtonElement>('.file-context-bar button')?.disabled).toBe(true);
  await activate('.file-find-toggle');
  expect(document.activeElement).toBe(sourceQuery());
  expect(await key(code, 'a', { ctrlKey: true })).toBe(0);
  expect(copy()).toEqual([]);
});

it('binds exact whole-copy permission to the original snapshot even when the bytes are identical', async () => {
  const { FileSource } = await import('../components/FileSource');
  const copy = sourceCopyFixture();
  const key = sourceKeyFixture();
  const file = source(snapPath);
  let owner = 1;
  const display = (id: number) => act(async () => root.render(createElement(FileSource, {
    file, currentSource: () => id === owner,
  })));
  await display(1);
  const code = container.querySelector<HTMLElement>('.file-viewer-code')!;
  code.parentElement!.getBoundingClientRect = () => new DOMRect(0, 0, 420, 200);
  code.focus();
  await key(code, 'a', { metaKey: true });
  expect(copy()).toEqual([['text/plain', file.content]]);
  owner = 2;
  await display(2);
  expect(document.getSelection()?.isCollapsed).toBe(false);
  expect(copy()).toEqual([]);
  await key(code, 'a', { ctrlKey: true });
  expect(copy()).toEqual([['text/plain', file.content]]);
  expect(bridge.read).not.toHaveBeenCalled();
});

it('uses native Edit Copy inside the source menu and rejects its callback after an identical refresh', async () => {
  const key = sourceKeyFixture();
  const content = 'first\r\n\r\nlast 🦊\r\n';
  const { rows, copy } = await sourceCopyRows(content);
  const code = rows[0].closest<HTMLElement>('.file-viewer-code')!;
  rows[0].focus();
  await key(code, 'a', { ctrlKey: true });
  await key(code, 'F10', { shiftKey: true });
  const actions = getContextMenuRequest()!.textActions!;
  expect(actions).toMatchObject({ copy: 'source-copy', selectAll: 'source-select-all' });
  await act(async () => { expect(copy()).toEqual([['text/plain', content]]); });
  expect(getContextMenuRequest()).toBeNull();
  expect(document.activeElement).toBe(rows[0]);
  await key(code, 'F10', { shiftKey: true });
  const stale = getContextMenuRequest()!.textActions!;
  bridge.read.mockResolvedValueOnce({ ...source(snapPath), content, size: new TextEncoder().encode(content).length });
  await activate('[data-refresh-file]');
  expect(stale.nativeCopy()).toBeUndefined();
  expect(bridge.read).toHaveBeenCalledTimes(2);
});

async function selectedSourceMenu(content: string, start: number, line: number, end: number, truncated = false) {
  const key = sourceKeyFixture();
  const { rows } = await sourceCopyRows(content, truncated);
  const code = rows[0].closest<HTMLElement>('.file-viewer-code')!;
  const endpoint = (index: number, offset: number): [Node, number] => {
    const cell = rows[index].nextElementSibling!;
    const walker = document.createTreeWalker(cell, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      const length = node.textContent!.length;
      if (offset <= length) return [node, offset];
      offset -= length;
    }
    throw Error('Missing selection endpoint');
  };
  const selection = document.getSelection()!;
  await act(async () => {
    code.focus();
    selection.setBaseAndExtent(...endpoint(line, end), ...endpoint(0, start));
    document.dispatchEvent(new Event('selectionchange'));
  });
  await key(code, 'F10', { shiftKey: true });
  const menu = getContextMenuRequest()!;
  expect(menu.textActions).toMatchObject({ copy: 'source-copy', selectAll: 'source-select-all' });
  const item = menu.sections[0].items.find(row => row.id === 'source-quote-selection');
  const choose = () => act(async () => {
    document.querySelector<HTMLButtonElement>('[data-menu-item="source-quote-selection"]')!.click();
  });
  return { code, selection, endpoint, item, choose };
}

it.each([
  ['before chosen after', 7, 0, 13, 'chosen', '1'],
  ['chosen', 0, 0, 6, 'chosen', '1'],
  ['head \tchosen 🦊  \r\n\r\n\tsuffix  neighbor', 5, 2, 9, '\tchosen 🦊  \n\n\tsuffix  ', '1-3'],
  ['a chosen\nneighbor', 2, 1, 0, 'chosen\n', '1'],
  ['chosen' + 'x'.repeat(12_001), 0, 0, 6, 'chosen', '1'],
] as const)('quotes only the highlighted source range in case %#', async (content, first, line, end, text, detail) => {
  const { item, choose } = await selectedSourceMenu(content, first, line, end);
  expect(item?.label).toBe('Quote selected text');
  if (content.length < 12_000) expect(container.querySelector('.file-context-bar [role=status]')?.textContent)
    .toContain('whole line');
  else expect(container.querySelector('.file-context-bar [role=status]')?.textContent).toContain('Shift+F10');
  await choose();
  expect(container.querySelector('.composer-quote-text')?.getAttribute('title')).toBe(text);
  expect(container.querySelector<HTMLElement>('.composer-quote')?.dataset.quoteDetail).toBe(snapPath + ':' + detail);
  expect(bridge.read).toHaveBeenCalledOnce();
  expect(bridge.invoke.mock.calls.some(([name]) => name === 'send_prompt')).toBe(false);
});

it.each([
  ['   text', 0, 3, false],
  ['too long ' + 'z'.repeat(12_000), 0, 12_001, false],
  ['preview\npartial', 0, 7, true],
  ['x🦊y', 0, 2, false],
  ['a\u0301b', 1, 3, false],
  ['👩🏾‍💻', 0, 2, false],
] as const)('omits unquotable exact source text in case %# without changing Copy', async (content, first, end, clipped) => {
  const { item } = await selectedSourceMenu(content, first, 0, end, clipped);
  expect(item).toBeUndefined();
  expect(container.querySelector('.composer-quote')).toBeNull();
});

it.each(['cursor', 'reversed', 'hidden', 'replacement', 'identical refresh'])(
  'rejects an exact source quote after %s changes the menu proof', async change => {
    const content = 'same same';
    const { item, selection, endpoint, code, choose } = await selectedSourceMenu(content, 0, 0, 4);
    expect(item?.label).toBe('Quote selected text');
    if (change === 'identical refresh') {
      bridge.read.mockResolvedValueOnce({ ...source(snapPath), content, size: content.length });
      await activate('[data-refresh-file]');
      await act(async () => item!.onSelect());
    } else {
      if (change === 'cursor') selection.setBaseAndExtent(...endpoint(0, 9), ...endpoint(0, 5));
      if (change === 'reversed') selection.setBaseAndExtent(...endpoint(0, 0), ...endpoint(0, 4));
      if (change === 'hidden') code.hidden = true;
      if (change === 'replacement') {
        const node = endpoint(0, 0)[0] as Text;
        node.replaceWith(node.cloneNode(true));
        selection.setBaseAndExtent(...endpoint(0, 4), ...endpoint(0, 0));
      }
      await choose();
    }
    expect(container.querySelector('.composer-quote')).toBeNull();
    expect(bridge.read).toHaveBeenCalledTimes(change === 'identical refresh' ? 2 : 1);
  });

it.each(['before', 'during'])('rechecks the file owner %s source focus returns from Quote', async timing => {
  const { FileSource } = await import('../components/FileSource');
  const { ContextMenuHost } = await import('../components/ContextMenu');
  const press = sourceKeyFixture();
  const onAdd = vi.fn();
  let owner = 1;
  const file = source(snapPath);
  await act(async () => root.render(createElement('div', null, createElement(FileSource, {
    file, currentSource: () => owner === 1, context: { onAdd, shortcut: '', matches: () => false },
  }), createElement(ContextMenuHost))));
  const code = container.querySelector<HTMLElement>('.file-viewer-code')!;
  code.parentElement!.getBoundingClientRect = () => new DOMRect(0, 0, 420, 200);
  const cell = code.querySelector<HTMLElement>('code.file-viewer-text')!;
  await act(async () => {
    code.focus();
    document.getSelection()!.selectAllChildren(cell);
    document.dispatchEvent(new Event('selectionchange'));
  });
  await press(code, 'F10', { shiftKey: true });
  const action = document.querySelector<HTMLButtonElement>('[data-menu-item="source-quote-selection"]')!;
  expect(action).not.toBeNull();
  if (timing === 'before') owner = 2;
  else code.addEventListener('focus', () => { owner = 2; }, { once: true });
  await act(async () => action.click());
  expect(owner).toBe(2);
  expect(onAdd).not.toHaveBeenCalled();
  expect(bridge.read).not.toHaveBeenCalled();
});

it('refuses stale source menu actions and hidden or untrusted selection triggers', async () => {
  const key = sourceKeyFixture();
  const { rows, copy } = await sourceCopyRows();
  const code = rows[0].closest<HTMLElement>('.file-viewer-code')!;
  rows[0].focus();
  await key(code, 'a', { metaKey: true, isTrusted: false });
  expect(document.getSelection()?.isCollapsed).toBe(true);
  code.hidden = true;
  await key(code, 'a', { metaKey: true });
  expect(document.getSelection()?.isCollapsed).toBe(true);
  code.hidden = false;
  rows[0].focus();
  await key(code, 'F10', { shiftKey: true });
  const menu = getContextMenuRequest()!;
  expect(menu.menuId).toBe('source-selection-menu');
  const select = menu.sections[0].items.find(item => item.id === 'source-select-all')!;
  await act(async () => hideContextMenu());
  bridge.read.mockResolvedValueOnce(source(snapPath));
  await activate('[data-refresh-file]');
  await act(async () => { await select.onSelect(); });
  expect(document.getSelection()?.isCollapsed).toBe(true);
  expect(copy()).toEqual([]);
  expect(bridge.read).toHaveBeenCalledTimes(2);
});

it('drops a focused source range on one Escape press and closes only on a new press', async () => {
  const { rows, copy } = await sourceCopyRows();
  const frame = rows[0].closest<HTMLElement>('.file-viewer-code-wrap')!;
  frame.scrollLeft = 123;
  await localKey(rows[0], 'ArrowDown', { shiftKey: true });
  expect(document.activeElement).toBe(rows[1]);
  expect(copy()).toEqual([['text/plain', 'one\ntwo']]);
  expect(await localKey(rows[1], 'Escape', { repeat: true })).toBe(true);
  expect(await localKey(rows[1], 'Escape', { isComposing: true })).toBe(false);
  expect(await localKey(rows[1], 'Escape', { keyCode: 229 })).toBe(false);
  rows[1].dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
  expect(await localKey(rows[1], 'Escape')).toBe(false);
  rows[1].dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
  const dialog = container.appendChild(document.createElement('dialog'));
  dialog.open = true;
  expect(await localKey(rows[1], 'Escape')).toBe(false);
  dialog.remove();
  expect(gutterSelection()).toEqual([1, 2]);
  expect(await localKey(rows[1], 'Escape')).toBe(true);
  expect(gutterSelection()).toEqual([]);
  expect(copy()).toEqual([]);
  expect(container.querySelector<HTMLButtonElement>('.file-context-bar > button')?.disabled).toBe(true);
  expect(container.querySelector('[data-jump], [data-jump-range], .composer-quote')).toBeNull();
  expect(frame.scrollLeft).toBe(123);
  expect(await localKey(rows[1], 'Escape', { repeat: true })).toBe(true);
  rows[1].dispatchEvent(new KeyboardEvent('keyup', { key: 'Escape', bubbles: true }));
  expect(document.activeElement).toBe(rows[1]);
  expect(await localKey(rows[1], 'Escape')).toBe(true);
  expect(frame.isConnected).toBe(false);
  expect(bridge.read).toHaveBeenCalledOnce();
});

it.each([false, true])('clears native Select All and its logical range, including incomplete files (%s)', async truncated => {
  const key = sourceKeyFixture();
  const content = 'one\r\n\r\nlast';
  const { rows, copy } = await sourceCopyRows(content, truncated);
  const code = rows[0].closest<HTMLElement>('.file-viewer-code')!;
  code.focus();
  expect(await key(code, 'a', { ctrlKey: true })).toBe(1);
  expect(gutterSelection()).toEqual([1, 2, 3]);
  expect(copy()).toEqual(truncated ? [] : [['text/plain', content]]);
  expect(await localKey(code, 'Escape')).toBe(true);
  expect(document.activeElement).toBe(code);
  expect(document.getSelection()?.isCollapsed).toBe(true);
  expect(gutterSelection()).toEqual([]);
  expect(copy()).toEqual([]);
  expect(bridge.read).toHaveBeenCalledOnce();
});

it('gives file Find and comment editing one Escape before reconsidering the focused source selection', async () => {
  const rows = await commentRows();
  await localKey(rows[0], 'ArrowDown', { shiftKey: true });
  await activate('.file-find-toggle');
  expect(await localKey(sourceQuery()!, 'Escape')).toBe(true);
  expect(sourceQuery()).toBeNull();
  expect(document.activeElement).toBe(rows[1]);
  expect(gutterSelection()).toEqual([1, 2]);
  expect(await localKey(rows[1], 'c')).toBe(true);
  const editor = container.querySelector<HTMLTextAreaElement>(sourceEditor)!;
  expect(document.activeElement).toBe(editor);
  expect(await localKey(editor, 'Escape')).toBe(true);
  expect(editor.isConnected).toBe(false);
  expect(gutterSelection()).toEqual([1, 2]);
  rows[1].focus();
  expect(await localKey(rows[1], 'Escape')).toBe(true);
  expect(gutterSelection()).toEqual([]);
  expect(document.activeElement).toBe(rows[1]);
  expect(container.querySelector('.composer-quote')).toBeNull();
});

it.each(['passive link', 'viewer toolbar'])('keeps the ordinary Escape close from the %s', async origin => {
  const { rows } = await sourceCopyRows();
  if (origin === 'viewer toolbar') {
    await localKey(rows[0], 'ArrowDown', { shiftKey: true });
    expect(gutterSelection()).toEqual([1, 2]);
    container.querySelector<HTMLButtonElement>('.file-viewer-close')!.focus();
  } else expect(linkedRows()).toEqual(['1', '2']);
  expect(await localKey(document.activeElement as HTMLElement, 'Escape')).toBe(true);
  expect(rows[0].isConnected).toBe(false);
  expect(bridge.read).toHaveBeenCalledOnce();
});

it.each(['identical', 'changed', 'failed'])('blocks range actions through a pending and %s reload', async outcome => {
  const { rows, copy } = await sourceCopyRows();
  const add = container.querySelector<HTMLButtonElement>('.file-context-bar > button')!;
  await localKey(rows[0], 'ArrowDown', { shiftKey: true });
  expect(copy()).toEqual([['text/plain', 'one\ntwo']]);
  expect(add.disabled).toBe(false);
  let finish!: (next: WorkspaceFileContent) => void;
  let fail!: (reason: Error) => void;
  bridge.read.mockReturnValueOnce(new Promise<WorkspaceFileContent>((resolve, reject) => {
    finish = resolve;
    fail = reject;
  }));
  await activate('[data-refresh-file]');
  expect(add.disabled).toBe(true);
  expect(gutterSelection()).toEqual([]);
  expect(copy()).toEqual([]);
  expect(await localKey(rows[1], 'c')).toBe(false);
  expect(await localKey(rows[1], 'ArrowDown', { shiftKey: true })).toBe(false);
  await localKey(rows[1], 'L', { keyCode: 76, code: 'KeyL', shiftKey: true, ctrlKey: true });
  await localKey(rows[1], 'k', { code: 'KeyK', ctrlKey: true });
  await activate('.file-context-bar > button');
  expect(container.querySelector('.composer-quote, .palette-row, [data-source-editor]')).toBeNull();
  const content = outcome === 'changed' ? 'one\nsix\nthree\n' : 'one\ntwo\nthree\n';
  await act(async () => {
    if (outcome === 'failed') fail(new Error('not available'));
    else finish({ ...source(snapPath), content, size: content.length, copy_ticket: snapshotTicket });
  });
  expect(gutterSelection()).toEqual([]);
  expect(copy()).toEqual([]);
  expect(add.isConnected).toBe(false);
  act(() => add.click());
  expect(container.querySelector('.composer-quote')).toBeNull();
  if (outcome === 'failed') {
    expect(container.querySelector('.file-viewer-message.is-error')).not.toBeNull();
  } else {
    expect(document.activeElement).toBe(rows[1]);
    expect(container.querySelector<HTMLButtonElement>('.file-context-bar > button')?.disabled).toBe(true);
    await activate('[aria-label="Select line 2"]');
    expect(copy()).toEqual([['text/plain', content.split('\n')[1]]]);
    act(() => add.click());
    expect(container.querySelector('.composer-quote')).toBeNull();
    await activate('.file-context-bar > button');
    expect(container.querySelector('.composer-quote')?.textContent).toContain(content.split('\n')[1]);
  }
  expect(bridge.read).toHaveBeenCalledTimes(2);
  expect(JSON.stringify(localStorage)).not.toContain(snapshotTicket);
});

it('retires the native text and line range when the same bytes return on a new read', async () => {
  const key = sourceKeyFixture();
  const content = 'one\r\n\r\nlast';
  const { rows, copy } = await sourceCopyRows(content);
  const code = rows[0].closest<HTMLElement>('.file-viewer-code')!;
  code.focus();
  expect(await key(code, 'a', { ctrlKey: true })).toBe(1);
  expect(copy()).toEqual([['text/plain', content]]);
  let finish!: (next: WorkspaceFileContent) => void;
  bridge.read.mockReturnValueOnce(new Promise<WorkspaceFileContent>(resolve => { finish = resolve; }));
  await activate('[data-refresh-file]');
  expect(document.activeElement).toBe(code);
  expect(document.getSelection()?.isCollapsed).toBe(true);
  expect(copy()).toEqual([]);
  await act(async () => finish({ ...source(snapPath), content, size: content.length, copy_ticket: snapshotTicket }));
  expect(document.activeElement).toBe(code);
  expect(document.getSelection()?.isCollapsed).toBe(true);
  await act(async () => { document.dispatchEvent(new Event('selectionchange')); });
  expect(gutterSelection()).toEqual([]);
  expect(copy()).toEqual([]);
  expect(container.querySelector<HTMLButtonElement>('.file-context-bar > button')?.disabled).toBe(true);
  expect(bridge.read).toHaveBeenCalledTimes(2);
});

it('keeps empty rows in native selection without inserting source text or claiming another selection', async () => {
  const { rows, copy } = await sourceCopyRows('first\r\n\r\n\n\t\nlast');
  const cells = rows.map(row => row.nextElementSibling!);
  expect(cells.map(cell => cell.textContent)).toEqual(['first', '', '', '\t', 'last']);
  expect(cells.map(cell => !!cell.querySelector('br[aria-hidden="true"]'))).toEqual([false, true, true, false, false]);
  const selection = document.getSelection()!;
  const head = document.createTreeWalker(cells[0], NodeFilter.SHOW_TEXT).nextNode()!;
  const tail = document.createTreeWalker(cells[4], NodeFilter.SHOW_TEXT).nextNode()!;
  await act(async () => {
    selection.setBaseAndExtent(tail, 2, head, 2);
    document.dispatchEvent(new Event('selectionchange'));
  });
  expect(container.querySelector('.file-context-bar')?.textContent).toContain('Lines 1–5');
  expect(copy()).toEqual([]);
  await activate('.file-wrap-toggle');
  expect(selection.anchorNode).toBe(tail);
  expect(selection.focusNode).toBe(head);
  expect(cells[1].firstElementChild?.tagName).toBe('BR');
  const outside = container.appendChild(document.createTextNode('Outside'));
  await act(async () => {
    selection.setBaseAndExtent(outside, 3, head, 1);
    document.dispatchEvent(new Event('selectionchange'));
  });
  expect(copy()).toEqual([]);
  await activate('.file-viewer-close');
  expect(copy()).toEqual([]);
  expect(bridge.read).toHaveBeenCalledOnce();
});

it('copies only a manual gutter selection in source order with the exact spaces, Unicode and separators', async () => {
  const selected = '  first 🦀\r\n\tsecond\n\r\nlast  ';
  const { rows, copy } = await sourceCopyRows('outside\n' + selected + '\r\noutside');
  expect(linkedRows()).toEqual(['1', '2']);
  expect(copy()).toEqual([]);
  rows[4].focus();
  await activate('[aria-label="Select line 5"]');
  expect(copy()).toEqual([['text/plain', 'last  ']]);
  for (let i = 4; i >= 2; i--) await localKey(rows[i], 'ArrowUp', { shiftKey: true });
  expect(document.activeElement).toBe(rows[1]);
  expect(copy()).toEqual([['text/plain', selected]]);
  expect(copy({ target: document.body })).toEqual([['text/plain', selected]]);
  expect(copy({ isTrusted: false })).toEqual([]);
  expect(copy({ defaultPrevented: true })).toEqual([]);
  expect(copy({ cancelable: false })).toEqual([]);
  expect(copy({ clipboardData: null })).toEqual([]);
  expect(copy({ target: rows[4] })).toEqual([]);
  expect(bridge.read).toHaveBeenCalledOnce();
  expect(container.querySelector('.composer-quote, [data-source-editor]')).toBeNull();
});

async function gutterPointer(target: HTMLElement, type: string, extra: PointerEventInit = {}) {
  await act(async () => {
    target.dispatchEvent(new PointerEvent(type, {
      pointerType: 'mouse', pointerId: 7, isPrimary: true, button: 0, buttons: type === 'pointerup' ? 0 : 1,
      clientY: target.getBoundingClientRect().top + 6, bubbles: true, cancelable: true, ...extra,
    }));
  });
}

const gutterSelection = () => Array.from(container.querySelectorAll<HTMLElement>('.file-viewer-line[data-selected]'),
  element => Number(element.dataset.line));

it('commits a single gutter range on release with the original blank lines, direction and Shift anchor', async () => {
  const { rows, copy } = await sourceCopyRows('outside\n  first 🦊\r\n\r\nlast\t\nend\n');
  rows[3].focus();
  await gutterPointer(rows[3], 'pointerdown');
  await gutterPointer(rows[1], 'pointermove');
  expect(gutterSelection()).toEqual([]);
  expect(copy()).toEqual([]);
  await gutterPointer(rows[1], 'pointerup');
  expect(gutterSelection()).toEqual([2, 3, 4]);
  expect(document.activeElement).toBe(rows[1]);
  expect(copy()).toEqual([['text/plain', '  first 🦊\r\n\r\nlast\t']]);
  await gutterPointer(rows[1], 'pointerdown', { shiftKey: true });
  await gutterPointer(rows[4], 'pointermove', { shiftKey: true });
  expect(gutterSelection()).toEqual([2, 3, 4]);
  await gutterPointer(rows[4], 'pointerup', { shiftKey: true });
  expect(gutterSelection()).toEqual([4, 5]);
  expect(document.activeElement).toBe(rows[4]);
  expect(copy()).toEqual([['text/plain', 'last\t\nend']]);
  // Scroll while held, then finish over another row at the original Y.
  await gutterPointer(rows[4], 'pointerdown', { clientY: 50 });
  await gutterPointer(rows[3], 'pointermove', { clientY: 31 });
  await gutterPointer(rows[2], 'pointermove', { clientY: 50 });
  await gutterPointer(rows[2], 'pointerup', { clientY: 50 });
  expect(gutterSelection()).toEqual([3, 4, 5]);
  expect(copy()).toEqual([['text/plain', '\r\nlast\t\nend']]);
  expect(bridge.read).toHaveBeenCalledOnce();
  expect(container.querySelector('.composer-quote, [data-source-editor]')).toBeNull();
});

it('keeps gutter drag subject to the ordinary quote cap and incomplete line rules', async () => {
  const large = 'x'.repeat(12_000);
  const { rows, copy } = await sourceCopyRows(large + '\ny\npartial', true);
  const add = container.querySelector<HTMLButtonElement>('.file-context-bar > button')!;
  await gutterPointer(rows[0], 'pointerdown');
  await gutterPointer(rows[1], 'pointermove');
  await gutterPointer(rows[1], 'pointerup');
  expect(add.disabled).toBe(true);
  expect(copy()).toEqual([['text/plain', large + '\ny']]);
  await gutterPointer(rows[1], 'pointerdown');
  await gutterPointer(rows[2], 'pointermove');
  await gutterPointer(rows[2], 'pointerup');
  expect(gutterSelection()).toEqual([2, 3]);
  expect(container.querySelector('.file-context-bar')?.textContent).toContain('last line is incomplete');
  expect(add.disabled).toBe(true);
  expect(copy()).toEqual([]);
});

it('ignores non-mouse, modified, stationary, released outside or interrupted gutter movement', async () => {
  const { rows } = await sourceCopyRows();
  const first = rows[0];
  const last = rows[2];
  for (const init of [{ isPrimary: false }, { ctrlKey: true }, { altKey: true }, { metaKey: true },
    { pointerType: 'touch' }, { pointerType: 'pen' }, { buttons: 2, button: 2 }]) {
    await gutterPointer(first, 'pointerdown', init);
    await gutterPointer(last, 'pointermove');
    await gutterPointer(last, 'pointerup');
    expect(gutterSelection()).toEqual([]);
  }
  await gutterPointer(first, 'pointerdown');
  await gutterPointer(last, 'pointerup');
  expect(gutterSelection()).toEqual([]);
  for (const interrupt of ['blur', 'contextmenu', 'pointercancel', 'lostpointercapture', 'visibilitychange',
    'truongcode-tray-visibility', 'outside', 'text', 'changed target', 'modifier', 'buttons', 'focus', 'watch']) {
    first.focus();
    await gutterPointer(first, 'pointerdown');
    await gutterPointer(last, 'pointermove');
    if (interrupt === 'outside') await gutterPointer(document.body, 'pointerup');
    else if (interrupt === 'text') await gutterPointer(last.nextElementSibling as HTMLElement, 'pointerup');
    else if (interrupt === 'changed target') await gutterPointer(rows[1], 'pointerup');
    else if (interrupt === 'modifier') await gutterPointer(last, 'pointerup', { altKey: true });
    else if (interrupt === 'buttons') await gutterPointer(last, 'pointermove', { buttons: 0 });
    else if (interrupt === 'focus') container.querySelector<HTMLElement>('.file-viewer-close')!.focus();
    else if (interrupt === 'watch') await changeSource(snapPath);
    else if (interrupt === 'visibilitychange') document.dispatchEvent(new Event(interrupt));
    else window.dispatchEvent(new Event(interrupt));
    await gutterPointer(last, 'pointerup');
    expect(gutterSelection(), interrupt).toEqual([]);
  }
  expect(bridge.read).toHaveBeenCalledOnce();
});

it('never transfers a held gutter press to another owner with identical rows or its late click', async () => {
  const { FileSource } = await import('../components/FileSource');
  const file = source(snapPath);
  const context = { onAdd: vi.fn(), matches: () => false, shortcut: '' };
  let owner = 1;
  const display = (id: number) => act(async () => root.render(createElement(FileSource, {
    file, context, initialLine: 1, currentSource: () => id === owner,
  })));
  await display(1);
  const [first, second] = container.querySelectorAll<HTMLButtonElement>('button.file-viewer-ln');
  await gutterPointer(first, 'pointerdown');
  await gutterPointer(second, 'pointermove', { clientY: 50 });
  owner = 2;
  await display(2);
  await gutterPointer(second, 'pointerup', { clientY: 50 });
  expect(gutterSelection()).toEqual([]);
  await gutterPointer(first, 'pointerdown');
  window.dispatchEvent(new Event('blur'));
  await gutterPointer(first, 'pointerup');
  await activate('[data-line="1"] button', 'click', { detail: 1 });
  expect(gutterSelection()).toEqual([]);
  await gutterPointer(first, 'pointerdown');
  first.hidden = true;
  await gutterPointer(first, 'pointerup');
  await activate('[data-line="1"] button', 'click', { detail: 1 });
  expect(gutterSelection()).toEqual([]);
  first.hidden = false;
  await gutterPointer(first, 'pointerdown');
  await gutterPointer(first, 'pointerup');
  await activate('[data-line="1"] button', 'click', { detail: 1 });
  expect(gutterSelection()).toEqual([1]);
  expect(context.onAdd).not.toHaveBeenCalled();
  expect(bridge.read).not.toHaveBeenCalled();
});

it('pages logical source lines under wrapping, preserving the Shift anchor and incomplete tail checks', async () => {
  const lines = Array.from({ length: 33 }, (_, i) => i === 11 ? 'long '.repeat(300) : String(i + 1));
  const { rows, copy } = await sourceCopyRows(lines.join('\r\n'), true);
  await activate('.file-wrap-toggle');
  expect(rows[0].closest('.file-viewer-code')?.classList.contains('is-wrapped')).toBe(true);
  rows[0].focus();
  expect(await localKey(rows[0], 'ArrowDown', { shiftKey: true })).toBe(true);
  expect(await localKey(rows[1], 'PageDown', { repeat: true })).toBe(true);
  expect(document.activeElement).toBe(rows[21]);
  expect(rows[0].getAttribute('aria-pressed')).toBe('true');
  expect(rows[21].getAttribute('aria-pressed')).toBe('false');
  expect(copy()).toEqual([]);
  expect(await localKey(rows[21], 'ArrowUp', { shiftKey: true })).toBe(true);
  expect(container.querySelector('.file-context-bar')?.textContent).toContain('Lines 1–21');
  expect(await localKey(rows[20], 'PageUp')).toBe(true);
  expect(copy()).toEqual([['text/plain', lines.slice(0, 21).join('\r\n')]]);
  expect(await localKey(rows[0], 'End')).toBe(true);
  expect(document.activeElement).toBe(rows[32]);
  expect(copy()).toEqual([]);
  await activate('[aria-label="Select line 33"]');
  expect(container.querySelector('.file-context-bar')?.textContent).toContain('last line is incomplete');
  expect(copy()).toEqual([]);
  expect(bridge.read).toHaveBeenCalledOnce();
});

it('leaves modified navigation, IME, hidden or unrelated controls and other owners alone', async () => {
  const { rows } = await sourceCopyRows();
  const first = rows[0];
  first.focus();
  for (const init of [{ ctrlKey: true }, { metaKey: true }, { altKey: true }, { isComposing: true }, { keyCode: 229 }]) {
    for (const key of ['End', 'PageDown', 'ArrowDown']) expect(await localKey(first, key, init)).toBe(false);
  }
  for (const key of ['End', 'PageDown']) expect(await localKey(first, key, { shiftKey: true })).toBe(false);
  expect(await localKey(rows[1], 'End')).toBe(false);
  first.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
  expect(await localKey(first, 'PageDown')).toBe(false);
  first.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
  const code = first.closest<HTMLElement>('.file-viewer-code')!;
  for (const attr of ['inert', 'hidden', 'aria-hidden']) {
    code.setAttribute(attr, 'true');
    expect(await localKey(first, 'ArrowDown')).toBe(false);
    code.removeAttribute(attr);
    first.focus();
  }
  const dialog = container.appendChild(document.createElement('dialog'));
  dialog.open = true;
  expect(await localKey(first, 'End')).toBe(false);
  dialog.remove();
  expect(document.activeElement).toBe(first);
  const close = container.querySelector<HTMLElement>('.file-viewer-close')!;
  close.focus();
  expect(await localKey(first, 'End')).toBe(false);
  expect(document.activeElement).toBe(close);
  expect(code.querySelector('[data-selected]')).toBeNull();
  expect(bridge.read).toHaveBeenCalledOnce();
});

it('does not reuse a stale or suspended source cursor even when the text is unchanged', async () => {
  const { FileSource } = await import('../components/FileSource');
  const file = source(snapPath);
  const context = { onAdd: vi.fn(), matches: () => false, shortcut: '' };
  let current = 1;
  const display = (owner: number, suspended = false) => act(async () => root.render(createElement(FileSource, {
    file, initialLine: 1, context, suspended, currentSource: () => owner === current,
  })));
  await display(1);
  const first = container.querySelector<HTMLButtonElement>('[data-line="1"] button')!;
  current = 2;
  expect(await localKey(first, 'End')).toBe(false);
  await display(2, true);
  expect(await localKey(first, 'End')).toBe(false);
  await display(2);
  expect(document.activeElement).toBe(first);
  expect(await localKey(first, 'End')).toBe(true);
  expect(document.activeElement?.getAttribute('aria-label')).toBe('Select line 3');
  expect(context.onAdd).not.toHaveBeenCalled();
  expect(bridge.read).not.toHaveBeenCalled();
});

it('keeps a complete logical line copy independent of the chat cap and excludes the partial tail', async () => {
  const large = 'value'.repeat(2600);
  const { rows, copy } = await sourceCopyRows(large + '\nvisible\npartial', true);
  rows[0].focus();
  await activate('[aria-label="Select line 1"]');
  await localKey(rows[0], 'ArrowDown', { shiftKey: true });
  expect(container.querySelector<HTMLButtonElement>('.file-context-bar > button')?.disabled).toBe(true);
  expect(copy()).toEqual([['text/plain', large + '\nvisible']]);
  await localKey(rows[1], 'ArrowDown', { shiftKey: true });
  expect(copy()).toEqual([]);
  expect(bridge.read).toHaveBeenCalledOnce();
});

it.each(['characters', 'IME', 'dialog', 'hidden', 'offscreen', 'focus', 'unselected', 'watch'])(
  'leaves Copy alone on %s after a manual gutter range', async reason => {
    const { rows, copy } = await sourceCopyRows();
    rows[0].focus();
    await localKey(rows[0], 'ArrowDown', { shiftKey: true });
    expect(copy()).toEqual([['text/plain', 'one\ntwo']]);
    if (reason === 'characters') {
      const text = rows[0].nextElementSibling!;
      const range = document.createRange();
      range.selectNodeContents(text);
      document.getSelection()!.removeAllRanges();
      document.getSelection()!.addRange(range);
    } else if (reason === 'IME') {
      rows[1].dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
    } else if (reason === 'dialog') {
      container.appendChild(document.createElement('dialog')).open = true;
    } else if (reason === 'hidden') rows[1].hidden = true;
    else if (reason === 'offscreen') rows[1].getBoundingClientRect = () => new DOMRect(0, 230, 30, 20);
    else if (reason === 'focus') container.querySelector<HTMLElement>('.file-viewer-close')!.focus();
    else if (reason === 'unselected') await localKey(rows[1], 'ArrowDown');
    else await changeSource(snapPath);
    expect(copy()).toEqual([]);
    expect(bridge.read).toHaveBeenCalledOnce();
  },
);

it('replaces a linked range with the latest explicit live line and returns passively on a verified file tab', async () => {
  await linkedSourceTabs();
  const enter = async (target: number) => {
    await activate('.file-viewer-panel [aria-label="Go to line"]');
    const input = container.querySelector<HTMLInputElement>('.source-line-jump input')!;
    await localInput(input, String(target));
    await localKey(input, 'Enter');
    expect(document.activeElement).toBe(container.querySelector('[data-line="' + target + '"] button'));
    expect(linkedRows()).toEqual([]);
  };
  await settleCommentFingerprint(() => enter(1));
  await settleCommentFingerprint(() => enter(3));
  await activate(sourceTabB);
  expect(container.querySelector('[data-jump]')).toBeNull();
  await settleCommentFingerprint(() => activate(sourceTabA));
  expect(container.querySelector('[data-jump]')?.getAttribute('data-line')).toBe('3');
  expect(linkedRows()).toEqual([]);
  expect(document.activeElement).toBe(container.querySelector(sourceTabA));
  expect(container.querySelector('[data-source-column], .file-viewer-line[data-selected]')).toBeNull();
  expect(container.querySelector<HTMLButtonElement>('.file-context-bar button')?.disabled).toBe(true);
  await activate('[data-line="1"] button');
  await activate(sourceTabB);
  await settleCommentFingerprint(() => activate(sourceTabA));
  expect(container.querySelector('[data-jump], [data-jump-range], .file-viewer-line[data-selected]')).toBeNull();
  expect(bridge.read).toHaveBeenCalledTimes(6);
});

it('corrects only the old vertical scroll after a verified linked tab returns in a shorter viewer', async () => {
  await linkedSourceTabs();
  let compact = false;
  const bounds = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    if (this.matches('.file-viewer-code-wrap')) return new DOMRect(0, 0, 400, compact ? 100 : 260);
    if (this.matches('.file-viewer-line[data-line="2"]')) {
      const top = this.closest('.file-viewer-code-wrap')!.scrollTop;
      return new DOMRect(0, (compact ? 380 : 100) - top, 400, 20);
    }
    return new DOMRect();
  });
  try {
    await activate(sourceTabB);
    compact = true;
    await settleCommentFingerprint(() => activate(sourceTabA));
    expect(container.querySelector('.file-viewer-code-wrap')?.scrollTop).toBe(340);
    expect(linkedRows()).toEqual(['2', '3']);
    expect(document.activeElement).toBe(container.querySelector(sourceTabA));
    expect(container.querySelector('.file-viewer-line[data-selected]')).toBeNull();
    expect(container.querySelector<HTMLButtonElement>('.file-context-bar button')?.disabled).toBe(true);
    expect(bridge.read).toHaveBeenCalledTimes(4);
  } finally { bounds.mockRestore(); }
});

it('retains a linked source range passively alongside Find without arming Add to chat', async () => {
  await linkedSourceTabs();
  await activate('.file-find-toggle');
  await localInput(sourceQuery()!, 'e');
  await localKey(sourceQuery()!, 'Enter');
  await activate(sourceTabB);
  expect(linkedRows()).toEqual([]);
  await settleCommentFingerprint(() => activate(sourceTabA));
  expect(linkedRows()).toEqual(['2', '3']);
  expect(linkedLabel()).toBe('Lines 2–3 highlighted');
  expect(container.querySelector('[data-jump] button')?.getAttribute('aria-description')).toBe(linkedLabel());
  expect(document.activeElement).toBe(container.querySelector(sourceTabA));
  expect(container.querySelector('.file-viewer-code [aria-pressed=true]')).toBeNull();
  expect(container.querySelector<HTMLButtonElement>('.file-context-bar button')?.disabled).toBe(true);
  expect(sourceOrdinal()).toBe('2 of 3');
  await localKey(sourceQuery()!, 'Escape');
  await activate(sourceTabB);
  await settleCommentFingerprint(() => activate(sourceTabA));
  expect(sourceQuery()).toBeNull();
  expect(linkedRows()).toEqual(['2', '3']);
  expect(bridge.read).toHaveBeenCalledTimes(6);
});

it.each(['content', 'ticket', 'close', 'gutter', 'text', 'hidden'])(
  'retires a linked source range after a change to %s, even when the original bytes return', async reason => {
    await linkedSourceTabs();
    if (reason === 'gutter') await activate('[data-line="1"] button');
    if (reason === 'text') {
      const text = container.querySelector('[data-line="1"] .file-viewer-text')!;
      await act(async () => {
        const range = document.createRange();
        range.selectNodeContents(text);
        const selection = document.getSelection()!;
        selection.removeAllRanges();
        selection.addRange(range);
        document.dispatchEvent(new Event('selectionchange'));
      });
    }
    if (reason === 'gutter' || reason === 'text') {
      expect(container.querySelector('.file-viewer-line[data-selected]')?.getAttribute('data-line')).toBe('1');
    }
    await activate(sourceTabB);
    const file = source('src/sample.rs');
    if (reason === 'ticket') bridge.read.mockResolvedValueOnce(file);
    if (reason === 'content') bridge.read.mockResolvedValueOnce({
      ...file, copy_ticket: snapshotTicket, content: 'one\nsix\nthree\n',
    });
    if (reason === 'hidden') {
      const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
      try {
        await act(async () => { document.dispatchEvent(new Event('visibilitychange')); });
      } finally {
        hidden.mockRestore();
      }
      await act(async () => { document.dispatchEvent(new Event('visibilitychange')); });
    }
    if (reason === 'close') {
      await activate('[aria-label="Close file src/sample.rs"]');
      await localKey(document.activeElement as HTMLElement, 'T', { ctrlKey: true, shiftKey: true, code: 'KeyT' });
    } else {
      await settleCommentFingerprint(() => activate(sourceTabA));
    }
    expect(container.querySelector('[data-jump], [data-jump-range], .file-viewer-line[data-selected]')).toBeNull();
    await activate(sourceTabB);
    await settleCommentFingerprint(() => activate(sourceTabA));
    expect(container.querySelector('[data-jump], [data-jump-range], .file-viewer-line[data-selected]')).toBeNull();
    expect(linkedLabel()).toBeNull();
  },
);

it('retains a single source line marker until switching to a rendered view', async () => {
  await mount('[Second](src/b.rs) [Guide](src/guide.md#L2)');
  vi.stubGlobal('__TAURI_INTERNALS__', { metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } } });
  bridge.read.mockImplementation(async (path: string) => ({
    ...(path === 'src/guide.md' ? markdown(path, source(path).content) : source(path)), copy_ticket: snapshotTicket,
  }));
  await activate(link);
  await activate('.file-viewer-close');
  await settleCommentFingerprint(async () => {
    await act(async () => container.querySelectorAll<HTMLElement>(link)[1]!.click());
  });
  const guide = '.file-tab-label[aria-label="src/guide.md"]';
  const marker = () => container.querySelector('[data-jump]')?.getAttribute('data-line');
  expect(marker()).toBe('2');
  await activate(sourceTabB);
  await settleCommentFingerprint(() => activate(guide));
  expect(marker()).toBe('2');
  expect(linkedRows()).toEqual([]);
  expect(document.activeElement).toBe(container.querySelector(guide));
  await activate('[data-file-view-mode=preview]');
  await activate('[data-file-view-mode=source]');
  expect(marker()).toBeUndefined();
  await activate(sourceTabB);
  await settleCommentFingerprint(() => activate(guide));
  expect(marker()).toBeUndefined();
});

it('lets a live gutter selection win before a linked source range can be verified', async () => {
  await linkedSourceTabs();
  await activate(sourceTabB);
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  const original = crypto.subtle.digest.bind(crypto.subtle);
  const digest = vi.spyOn(crypto.subtle, 'digest').mockImplementation(async (...args) => {
    await gate;
    return original(...args);
  });
  try {
    await activate(sourceTabA);
    expect(digest).toHaveBeenCalled();
    expect(linkedRows()).toEqual([]);
    await activate('[data-line="1"] button');
    await act(async () => {
      release();
      await Promise.all(digest.mock.results.map(result => result.value));
    });
    expect(linkedRows()).toEqual([]);
    expect(container.querySelector('.file-viewer-line[data-selected]')?.getAttribute('data-line')).toBe('1');
  } finally {
    release();
    digest.mockRestore();
  }
  await activate(sourceTabB);
  await settleCommentFingerprint(() => activate(sourceTabA));
  expect(container.querySelector('[data-jump], [data-jump-range], .file-viewer-line[data-selected]')).toBeNull();
});

async function searchedSourceTabs() {
  await mount('[Second](src/b.rs)', true);
  vi.stubGlobal('__TAURI_INTERNALS__', { metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } } });
  bridge.read.mockImplementation(async (path: string) => ({ ...source(path), copy_ticket: snapshotTicket }));
  await activate(link);
  await activate('.file-viewer-close');
  bridge.read.mockResolvedValueOnce(source('src/sample.rs'));
  await activate('.tool-summary-toggle');
  await activate('.tool-open-file');
  await activate('.file-find-toggle');
  await settleCommentFingerprint(() => localInput(sourceQuery()!, 'e'));
  await localKey(sourceQuery()!, 'Enter');
  expect(sourceOrdinal()).toBe('2 of 3');
  await activate(sourceTabB);
  expect(sourceQuery()).toBeNull();
}

it('restores the exact source-tab Find occurrence passively and drops it immediately on dismissal', async () => {
  await searchedSourceTabs();
  await activate('.file-find-toggle');
  await settleCommentFingerprint(() => localInput(sourceQuery()!, 'two'));
  await settleCommentFingerprint(() => activate(sourceTabA));
  expect(sourceQuery()?.value).toBe('e');
  expect(sourceOrdinal()).toBe('2 of 3');
  expect(document.activeElement).toBe(container.querySelector(sourceTabA));
  expect(bridge.read).toHaveBeenCalledTimes(4);
  await localKey(document.activeElement as HTMLElement, 'g', { ctrlKey: true, code: 'KeyG' });
  expect(sourceOrdinal()).toBe('3 of 3');
  await localKey(document.activeElement as HTMLElement, 'f', { ctrlKey: true, code: 'KeyF' });
  expect(document.activeElement).toBe(sourceQuery());
  expect(sourceQuery()?.selectionEnd).toBe(1);
  await localKey(sourceQuery()!, 'Escape');
  expect(sourceQuery()).toBeNull();
  await settleCommentFingerprint(() => activate(sourceTabB));
  expect(sourceQuery()?.value).toBe('two');
  await activate(sourceTabA);
  expect(sourceQuery()).toBeNull();
  await activate('.file-viewer-close');
  await activate(link);
  expect(sourceQuery()).toBeNull();
  expect(bridge.read).toHaveBeenCalledTimes(7);
  expect(JSON.stringify(localStorage)).not.toContain('"two"');
});

it.each(['changed', 'partial', 'unsigned', 'hidden', 'removed'])(
  'forgets a source query on %s access even if the original file later returns', async reason => {
    await searchedSourceTabs();
    const path = 'src/sample.rs';
    if (reason === 'hidden') {
      const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
      try {
        await act(async () => { document.dispatchEvent(new Event('visibilitychange')); });
      } finally {
        hidden.mockRestore();
      }
      await act(async () => { document.dispatchEvent(new Event('visibilitychange')); });
    } else if (reason === 'removed') {
      await activate('[aria-label="Close file src/sample.rs"]');
      expect(container.querySelector(sourceTabA)).toBeNull();
      await localKey(document.activeElement as HTMLElement, 'T', { ctrlKey: true, shiftKey: true, code: 'KeyT' });
      expect(container.querySelector(sourceTabA)).toBeTruthy();
    } else {
      bridge.read.mockResolvedValueOnce({
        ...source(path), copy_ticket: reason === 'unsigned' ? undefined : snapshotTicket,
        truncated: reason === 'partial', content: reason === 'changed' ? 'one\nsix\nthree\n' : source(path).content,
      });
    }
    if (reason !== 'removed') await settleCommentFingerprint(() => activate(sourceTabA));
    expect(sourceQuery()).toBeNull();
    expect(container.querySelector('.file-find-highlights')).toBeNull();
    await activate(sourceTabB);
    await settleCommentFingerprint(() => activate(sourceTabA));
    expect(sourceQuery()).toBeNull();
    expect(bridge.read).toHaveBeenCalledTimes(6);
  },
);

async function editSourceNote(prompt?: string) {
  bridge.read.mockResolvedValueOnce(draftFile);
  await mount('[Notes](docs/notes.md)');
  if (prompt) typeDraft(container.querySelector<HTMLTextAreaElement>('.composer-input')!, prompt);
  await activate(link);
  await settleCommentFingerprint(() => activate('[data-file-view-mode=source]'));
  await activate('[data-line="2"] button');
  await activate('[data-source-focus=new]');
  const input = container.querySelector<HTMLTextAreaElement>(sourceEditor)!;
  typeDraft(input, commentText);
  expect(container.querySelector<HTMLButtonElement>(saveComment)?.disabled).toBe(false);
  return input;
}

async function commentRows(content?: string, truncated = false) {
  let fixture!: Awaited<ReturnType<typeof sourceCopyRows>>;
  await settleCommentFingerprint(async () => { fixture = await sourceCopyRows(content, truncated); });
  return fixture.rows;
}

it('starts a comment on the focused number without promoting a passive link to a selection', async () => {
  const rows = await commentRows();
  expect(linkedRows()).toEqual(['1', '2']);
  expect(gutterSelection()).toEqual([]);
  expect(rows[0].title).toContain('C to comment');
  expect(rows[0].getAttribute('aria-keyshortcuts')?.split(' ')).toContain('C');
  expect(await localKey(rows[0], 'c')).toBe(true);
  const input = container.querySelector<HTMLTextAreaElement>(sourceEditor)!;
  expect(document.activeElement).toBe(input);
  expect(input.value).toBe('');
  expect(container.querySelector('.source-comment-label')?.textContent).toBe('Comment on line 1');
  expect(gutterSelection()).toEqual([1]);
  expect(container.querySelector<HTMLButtonElement>(saveComment)?.disabled).toBe(true);
  typeDraft(input, commentText);
  expect(await localKey(input, 'c')).toBe(false);
  // The editor still accepts ordinary clicks to reattach this draft.
  const row = rows[1];
  await gutterPointer(row, 'pointerdown');
  row.focus();
  await gutterPointer(row, 'pointerup');
  await activate('[data-line="2"] button', 'click', { detail: 1 });
  expect(await localKey(row, 'c')).toBe(false);
  expect(container.querySelector(sourceEditor)).toBe(input);
  const use = Array.from(container.querySelectorAll<HTMLButtonElement>('[data-source-editor] button'))
    .find(button => button.textContent === 'Use line 2')!;
  await act(async () => use.click());
  expect(container.querySelector('.source-comment-label')?.textContent).toBe('Comment on line 2');
  expect(input.value).toBe(commentText);
  await activate('[data-source-cancel]');
  expect(container.querySelector(sourceEditor)).toBeNull();
  expect(container.querySelector('.source-comment-controls')?.textContent).toContain('Undo discard');
  expect(container.querySelector('.composer-quote')).toBeNull();
  expect(JSON.stringify(localStorage)).not.toContain(commentText);
  expect(bridge.read).toHaveBeenCalledOnce();
});

it('comments on the focused range and complete blank lines but never a partial end', async () => {
  const rows = await commentRows('one\n\nthird\npartial', true);
  rows[2].focus();
  await activate('[data-line="3"] button');
  expect(await localKey(rows[2], 'ArrowUp', { shiftKey: true })).toBe(true);
  expect(await localKey(rows[1], 'C')).toBe(true);
  expect(container.querySelector('.source-comment-label')?.textContent).toBe('Comment on lines 2–3');
  await activate('[data-source-cancel]');
  rows[1].focus();
  await activate('[data-line="2"] button');
  expect(container.querySelector<HTMLButtonElement>('.file-context-bar > button')?.disabled).toBe(true);
  expect(await localKey(rows[1], 'c')).toBe(true);
  expect(container.querySelector('.source-comment-label')?.textContent).toBe('Comment on line 2');
  await activate('[data-source-cancel]');
  rows[3].focus();
  expect(rows[3].title).not.toContain('C to comment');
  expect(await localKey(rows[3], 'c')).toBe(false);
  await activate('[data-line="4"] button');
  await localKey(rows[3], 'ArrowUp', { shiftKey: true });
  expect(gutterSelection()).toEqual([3, 4]);
  expect(await localKey(rows[2], 'c')).toBe(false);
  expect(container.querySelector(sourceEditor)).toBeNull();
  expect(bridge.read).toHaveBeenCalledOnce();
});

it('requires an unmodified, visible, current comment target and keeps other keys native', async () => {
  const [first, second] = await commentRows();
  expect(document.activeElement).toBe(first);
  for (const init of [{ metaKey: true }, { ctrlKey: true }, { altKey: true }, { shiftKey: true },
    { isComposing: true }, { keyCode: 229 }, { repeat: true }]) {
    expect(await localKey(first, 'c', init)).toBe(false);
  }
  expect(await localKey(first, 'Enter')).toBe(false);
  expect(await localKey(first, ' ')).toBe(false);
  expect(await localKey(second, 'c')).toBe(false);
  first.hidden = true;
  expect(await localKey(first, 'c')).toBe(false);
  first.hidden = false;
  first.focus();
  const rect = first.getBoundingClientRect;
  first.getBoundingClientRect = () => new DOMRect(0, 230, 30, 20);
  expect(await localKey(first, 'c')).toBe(false);
  first.getBoundingClientRect = rect;
  const range = document.createRange();
  range.selectNodeContents(second.nextElementSibling!);
  document.getSelection()!.removeAllRanges();
  document.getSelection()!.addRange(range);
  expect(await localKey(first, 'c')).toBe(false);
  document.getSelection()!.removeAllRanges();
  await changeSource(snapPath);
  expect(await localKey(first, 'c')).toBe(false);
  expect(container.querySelector(sourceEditor)).toBeNull();
  expect(container.querySelector('.composer-quote')).toBeNull();
  expect(bridge.read).toHaveBeenCalledOnce();
});

async function sourceVisitSetup(remote = false) {
  const original = bridge.invoke.getMockImplementation()!;
  const second = session({ id: SESSION_ID_2, title: 'Another chat' });
  const sessions = remote ? [session()] : [session(), second];
  const projects = ['/work/demo', '/work/other'].map(path => ({ path, name: path.slice(6), updated_at: 1, session_count: 1 }));
  bridge.invoke.mockImplementation(async (cmd, args) => {
    if (cmd === 'bootstrap') return { ...displayed, sessions };
    if (remote && cmd === 'list_projects') return projects;
    if (remote && cmd === 'get_home_overview') {
      return { workspace_path: '/work/demo', projects, sessions: [{ ...second, workspace_path: '/work/other' }] };
    }
    if (cmd === 'load_session' && args.sessionId === SESSION_ID_2) return snapshot({
      session: second, sessions, messages: [userMessage('other', 'Another message', 1, SESSION_ID_2)],
    });
    return original(cmd, args);
  });
  const input = await editSourceNote();
  input.focus();
  input.setSelectionRange(2, 8, 'backward');
  return input;
}

const otherSessionRow = '.session-row[data-session-id="' + SESSION_ID_2 + '"]';
const sourceVisits = () => bridge.invoke.mock.calls.filter(([cmd]) =>
  ['begin_new_thread', 'load_session', 'open_session_anywhere', 'send_prompt'].includes(cmd));

it.each([
  ['sibling', otherSessionRow],
  ['other workspace', otherSessionRow],
  ['current chat', '.session-row[data-session-id="' + SESSION_ID + '"]'],
  ['new chat', '.new-session-item'],
  ['Home', '.sidebar-brand'],
  ['Search', '.sidebar-primary-nav button:nth-child(2)'],
])('protects the active source note and backward selection on a visit to %s', async (visit, selector) => {
  const input = await sourceVisitSetup(visit === 'other workspace');
  const control = container.querySelector<HTMLButtonElement>(selector)!;
  expect(control, selector).toBeTruthy();
  act(() => control.focus());
  await activate(selector, 'click', { detail: 1 });
  expect(sourceVisits()).toEqual([]);
  expect(container.querySelector(sourceEditor)).toBe(input);
  expect(document.activeElement).toBe(input);
  expect([input.value, input.selectionStart, input.selectionEnd, input.selectionDirection])
    .toEqual([commentText, 2, 8, 'backward']);
  expect(container.querySelector<HTMLButtonElement>(saveComment)?.disabled).toBe(false);
  expect(container.textContent).toContain('Save or cancel the comment first');
  expect(JSON.stringify(localStorage)).not.toContain(commentText);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(draftFile.path);
});

it.each(['save', 'cancel'])('allows a fresh chat visit after explicit %s of a blocked source note', async action => {
  const input = await sourceVisitSetup();
  await activate(otherSessionRow);
  expect(container.querySelector(sourceEditor)).toBe(input);
  expect(sourceVisits()).toEqual([]);
  await activate(action === 'save' ? saveComment : '[data-source-cancel]');
  expect(container.querySelector(sourceEditor)).toBeNull();
  expect(JSON.stringify(localStorage).includes(commentText)).toBe(action === 'save');
  expect(sourceVisits()).toEqual([]);
  await activate(otherSessionRow);
  expect(sourceVisits()).toEqual([['load_session', { sessionId: SESSION_ID_2, target: { workspace: '/work/demo', created_at: session().created_at, parent_id: null } }]]);
  expect(container.querySelector('.file-viewer-layer')).toBeNull();
  expect(container.querySelector('.session-row.is-active')?.getAttribute('data-session-id')).toBe(SESSION_ID_2);
  expect(container.textContent).not.toContain(commentText);
});

const sourceMoveConfirm = '[data-testid="move-session-confirm"]';
const sourceMoveCalls = () => bridge.invoke.mock.calls.filter(([cmd]) => [
  'move_session_targets', 'prepare_session_move', 'move_session', 'discard_session_move',
].includes(cmd));

function sourceMoveMenu(id = SESSION_ID) {
  const prior = bridge.invoke.getMockImplementation()!;
  const source = '/work/demo';
  const destination = '/work/other';
  bridge.invoke.mockImplementation(async (cmd, args) => {
    if (cmd === 'move_session_targets') return {
      session_id: id, workspace_path: source, warnings: [],
      groups: [{ project_name: 'Demo', project_path: source, is_active: true, is_current: true, locations: [
        { path: source, name: 'Demo', kind: 'root', branch: null, is_current: true, is_active: true },
        { path: destination, name: 'Other', kind: 'worktree', branch: 'next', is_current: false, is_active: false },
      ] }],
    };
    if (cmd === 'prepare_session_move') return {
      session_id: id, review_id: 'source-review', source, destination, branch: 'next',
      title: 'Chat', workers: 1, snapshots: 0,
    };
    if (cmd === 'discard_session_move') return;
    if (cmd === 'move_session') return { ...displayed, workspace_path: id === SESSION_ID ? destination : source };
    return prior(cmd, args);
  });
  return async (restore?: HTMLButtonElement) => {
    await activate('.session-row[data-session-id="' + id + '"]', 'contextmenu', { button: 2 });
    const move = document.querySelector<HTMLButtonElement>('[data-session-action="move"]')!;
    expect(move.disabled).toBe(false);
    await act(async () => {
      restore?.click();
      move.click();
    });
  };
}

it.each(['save', 'cancel'])('allows moving this chat only after explicit %s of an unfinished source note', async action => {
  const input = await sourceVisitSetup();
  const open = sourceMoveMenu();
  await open();
  expect(sourceMoveCalls()).toEqual([]);
  expect(container.querySelector(sourceMoveConfirm)).toBeNull();
  expect(document.activeElement).toBe(input);
  expect([input.value, input.selectionStart, input.selectionEnd, input.selectionDirection])
    .toEqual([commentText, 2, 8, 'backward']);
  expect(container.textContent).toContain('Save or cancel the comment first');
  await activate(action === 'save' ? saveComment : '[data-source-cancel]');
  expect(container.querySelector(sourceEditor)).toBeNull();
  expect(JSON.stringify(localStorage).includes(commentText)).toBe(action === 'save');
  const saved = readSourceRecord();
  expect(saved.notes).toEqual(action === 'save' ? [expect.objectContaining({
    workspace: '/work/demo', session: SESSION_ID, path: draftFile.path, body: commentText,
  })] : []);
  expect(sourceMoveCalls()).toEqual([]);
  await open();
  expect(container.textContent).toContain('1 worker chat moves');
  await activate(sourceMoveConfirm);
  expect(sourceMoveCalls().at(-1)).toEqual(['move_session', {
    sessionId: SESSION_ID, workspacePath: '/work/other', reviewId: 'source-review',
  }]);
  expect(container.querySelector(sourceMoveConfirm)).toBeNull();
  expect(JSON.stringify(localStorage).includes(commentText)).toBe(action === 'save');
  expect(readSourceRecord()).toEqual(saved);
  expect(container.querySelector('.file-comments-toggle')).toBeNull();
});

it('allows moving a different chat beside an unfinished source note', async () => {
  const input = await sourceVisitSetup();
  const open = sourceMoveMenu(SESSION_ID_2);
  await open();
  await activate(sourceMoveConfirm);
  expect(sourceMoveCalls().at(-1)).toEqual(['move_session', {
    sessionId: SESSION_ID_2, workspacePath: '/work/other', reviewId: 'source-review',
  }]);
  expect(container.querySelector(sourceEditor)).toBe(input);
  expect([input.value, input.selectionStart, input.selectionEnd, input.selectionDirection])
    .toEqual([commentText, 2, 8, 'backward']);
  expect(JSON.stringify(localStorage)).not.toContain(commentText);
});

it('releases a prepared move if Undo discard restored a source note in the same render', async () => {
  await sourceVisitSetup();
  await activate('[data-source-cancel]');
  const restore = container.querySelector<HTMLButtonElement>('.source-comment-controls button')!;
  expect(restore.textContent).toContain('Undo discard');
  const open = sourceMoveMenu();
  await open(restore);
  const input = container.querySelector<HTMLTextAreaElement>(sourceEditor)!;
  expect(input.value).toBe(commentText);
  await activate(sourceMoveConfirm);
  expect(sourceMoveCalls().map(([cmd]) => cmd)).toEqual([
    'move_session_targets', 'prepare_session_move', 'discard_session_move',
  ]);
  expect(sourceMoveCalls().at(-1)?.[1]).toEqual({ reviewId: 'source-review' });
  expect(container.querySelector(sourceMoveConfirm)).toBeNull();
  expect(document.activeElement).toBe(input);
  expect([input.value, input.selectionStart, input.selectionEnd, input.selectionDirection])
    .toEqual([commentText, 2, 8, 'backward']);
  expect(container.textContent).toContain('Save or cancel the comment first');
  expect(JSON.stringify(localStorage)).not.toContain(commentText);
});

async function refreshSourceOwner(change: 'moved' | 'deleted' | 'rename' | 'archive' | 'duplicate' | 'replaced') {
  const previous = bridge.invoke.getMockImplementation()!;
  const original = displayed.session!;
  const second = session({ id: SESSION_ID_2, title: 'Another chat' });
  const stale = change === 'moved' || change === 'deleted';
  const current = change === 'rename' ? { ...original, title: 'Renamed elsewhere', updated_at: original.updated_at + 1 } : original;
  const listed = change === 'replaced' ? { ...current, created_at: current.created_at + 5 } : current;
  const rows = stale ? [second] : change === 'duplicate' ? [current, second, current] : [listed, second];
  bridge.invoke.mockImplementation(async (cmd, args) => {
    if (cmd === 'bootstrap') return {
      ...displayed, session: current, sessions: rows,
      ...(stale || change === 'replaced' ? { messages: [], warnings: ['The chat changed. Open it again.'] } : {}),
    };
    if (cmd === 'get_session_archives') return change === 'archive' ? { [SESSION_ID]: true } : {};
    if (change === 'moved' && cmd === 'get_home_overview') return {
      workspace_path: displayed.workspace_path, projects: [
        { path: '/work/other', name: 'Other', updated_at: 1, session_count: 1 },
      ], sessions: [{ ...current, workspace_path: '/work/other' }],
    };
    return previous(cmd, args);
  });
  const now = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 2_000);
  try {
    await act(async () => { window.dispatchEvent(new Event('focus')); });
    expect(bridge.invoke.mock.calls.filter(([cmd]) => cmd === 'bootstrap')).toHaveLength(2);
  } finally {
    now.mockRestore();
  }
}

it.each(['moved', 'deleted', 'duplicate', 'replaced', 'rename', 'archive'] as const)(
  'rechecks a source note against the complete workspace listing after %s', async change => {
    const input = await (change === 'replaced' ? editSourceNote('Keep the earlier prompt') : sourceVisitSetup());
    await refreshSourceOwner(change);
    if (change === 'replaced') expect(container.textContent).toContain('verify the draft before sending');
    expect(container.querySelector(sourceEditor)).toBe(input);
    await activate(saveComment);
    if (change === 'rename' || change === 'archive') {
      expect(container.querySelector(sourceEditor)).toBeNull();
      expect(JSON.stringify(localStorage)).toContain(commentText);
    } else {
      expect(container.querySelector(sourceEditor)).toBe(input);
      expect(input.value).toBe(commentText);
      expect(container.querySelector('.source-comment-error')?.textContent).toContain('Copy your comment');
      expect(JSON.stringify(localStorage)).not.toContain(commentText);
      await activate('[data-source-cancel]');
      expect(container.querySelector(sourceEditor)).toBeNull();
      expect(JSON.stringify(localStorage)).not.toContain(commentText);
    }
    expect(sourceVisits()).toEqual([]);
  });

it('rejects a delayed source note transaction when the reviewed chat leaves the workspace before writing', async () => {
  const input = await sourceVisitSetup();
  const revisions = await import('../lib/reviewCommentRevision');
  let release!: () => void;
  const transaction = vi.spyOn(revisions, 'withReviewRevision').mockImplementation(async (_signal, commit, scope) => {
    expect(scope).toBe('source');
    await new Promise<void>(resolve => { release = resolve; });
    commit({ observed: undefined, advance: vi.fn() });
  });
  try {
    vi.stubGlobal('indexedDB', {});
    await activate(saveComment);
    expect(transaction).toHaveBeenCalledTimes(1);
    await refreshSourceOwner('moved');
    await act(async () => { release(); });
    expect(container.querySelector(sourceEditor)).toBe(input);
    expect(input.value).toBe(commentText);
    expect(container.querySelector('.source-comment-error')?.textContent).toContain('Copy your comment');
    expect(JSON.stringify(localStorage)).not.toContain(commentText);
    expect(sourceVisits()).toEqual([]);
  } finally {
    transaction.mockRestore();
  }
});

it('keeps line navigation out of the active source comment editor and its draft', async () => {
  const input = await editSourceNote();
  const first = container.querySelector<HTMLButtonElement>('[data-line="1"] button')!;
  input.focus();
  expect(await localKey(input, 'End')).toBe(false);
  expect(await localKey(input, 'PageDown')).toBe(false);
  first.focus();
  expect(await localKey(first, 'End')).toBe(false);
  expect(document.activeElement).toBe(first);
  expect(input.value).toBe(commentText);
  expect(Array.from(container.querySelectorAll('.file-viewer-line[data-selected]'),
    row => row.getAttribute('data-line'))).toEqual(['2']);
});

it('keeps the editor in Source mode until explicit cancel, then allows Preview', async () => {
  const input = await editSourceNote();
  const previewMode = '[data-file-view-mode=preview]';
  expect(container.querySelector<HTMLButtonElement>(previewMode)?.disabled).toBe(true);
  await activate(previewMode);
  await activate('.file-viewer-close');
  expect(container.querySelector(sourceEditor)).toBe(input);
  expect(input.value).toBe(commentText);
  await activate('[data-source-cancel]');
  expect(container.querySelector<HTMLButtonElement>(previewMode)?.disabled).toBe(false);
  await activate(previewMode);
  expect(container.querySelector(sourceEditor)).toBeNull();
  expect(container.querySelector(preview + ' h1')?.textContent).toBe('Heading');
  expect(JSON.stringify(localStorage)).not.toContain(commentText);
});

it('pauses the same typed source note while another read asks for permission', async () => {
  const input = await editSourceNote();
  input.setSelectionRange(2, 5);
  const request = { id: 'other', action: 'read', target: 'src/other.rs', session_id: SESSION_ID } as const;
  await act(async () => bridge.agent?.({ payload: { type: 'permission_requested', request } }));
  expect(container.querySelector('.file-viewer-layer[inert] [data-source-editor] textarea')).toBe(input);
  expect(container.querySelector<HTMLButtonElement>(saveComment)?.disabled).toBe(true);
  await activate(saveComment);
  await settleCommentFingerprint(() => act(async () => bridge.agent?.({
    payload: { type: 'permission_resolved', request_id: request.id, decision: 'deny' },
  })));
  expect(container.querySelector(sourceEditor)).toBe(input);
  expect(input.value).toBe(commentText);
  expect([input.selectionStart, input.selectionEnd]).toEqual([2, 5]);
  expect(container.querySelector<HTMLButtonElement>(saveComment)?.disabled).toBe(false);
  expect(JSON.stringify(localStorage)).not.toContain(commentText);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(draftFile.path);
});

it('keeps a typed note and its caret while a fresh ticket retires the raw selection', async () => {
  const input = await editSourceNote();
  input.focus();
  input.setSelectionRange(2, 6, 'backward');
  expect((await activate('[data-refresh-file]', 'mousedown', { button: 2 })).defaultPrevented).toBe(false);
  expect((await activate('[data-refresh-file]', 'mousedown', { button: 0 })).defaultPrevented).toBe(true);
  let finish!: (next: WorkspaceFileContent) => void;
  bridge.read.mockReturnValueOnce(new Promise<WorkspaceFileContent>(resolve => { finish = resolve; }));
  await activate('[data-refresh-file]');
  expect(container.querySelector<HTMLButtonElement>(saveComment)?.disabled).toBe(true);
  expect(document.activeElement).toBe(input);
  await settleCommentFingerprint(() => act(async () => finish({ ...draftFile, copy_ticket: snapshotTicket })));
  expect(container.querySelector(sourceEditor)).toBe(input);
  expect(document.activeElement).toBe(input);
  expect(input.value).toBe(commentText);
  expect([input.selectionStart, input.selectionEnd, input.selectionDirection]).toEqual([2, 6, 'backward']);
  expect(gutterSelection()).toEqual([]);
  expect(container.querySelector<HTMLButtonElement>(saveComment)?.disabled).toBe(false);
  expect(container.querySelector('.composer-quote')).toBeNull();
  expect(JSON.stringify(localStorage)).not.toContain(commentText);
  expect(bridge.read).toHaveBeenCalledTimes(2);
});

it.each(['failure', 'binary', 'other path'])('keeps a typed source note through refresh %s until a verified reread', async result => {
  const input = await editSourceNote();
  if (result === 'failure') bridge.read.mockRejectedValueOnce(new Error('not available'));
  else bridge.read.mockResolvedValueOnce(result === 'binary'
    ? { ...draftFile, binary: true, content: '' } : { ...draftFile, path: 'docs/other.md' });
  await activate('[data-refresh-file]');
  expect(container.querySelector(sourceEditor)).toBe(input);
  expect(container.querySelector('[data-file-stale=unavailable]')?.textContent).toContain('Retry');
  expect(container.querySelector('.file-viewer-message, [data-file-binary]')).toBeNull();
  expect(container.querySelector<HTMLButtonElement>(saveComment)?.disabled).toBe(true);
  typeDraft(input, commentText + ' continued');
  await activate(saveComment);
  expect(JSON.stringify(localStorage)).not.toContain(commentText);
  bridge.read.mockResolvedValueOnce({ ...draftFile });
  await settleCommentFingerprint(() => activate('[data-file-stale=unavailable]'));
  expect(container.querySelector(sourceEditor)).toBe(input);
  expect(input.value).toBe(commentText + ' continued');
  expect(container.querySelector('[data-file-stale]')).toBeNull();
  expect(container.querySelector<HTMLButtonElement>(saveComment)?.disabled).toBe(false);
  expect(JSON.stringify(localStorage)).not.toContain(commentText);
  expect(bridge.read.mock.calls).toEqual(Array(3).fill([draftFile.path]));
});

it('requires reattachment when text changes after an unavailable read with identical metadata', async () => {
  const input = await editSourceNote();
  bridge.read.mockRejectedValueOnce(new Error('missing')).mockResolvedValueOnce({
    ...draftFile, content: '# Heading\ntwo\n',
  });
  await activate('[data-refresh-file]');
  await settleCommentFingerprint(() => activate('[data-file-stale]'));
  expect(container.querySelector(sourceEditor)).toBe(input);
  expect(container.querySelector('.source-comment-panel')?.textContent).toContain('reattach this comment');
  expect(container.querySelector<HTMLButtonElement>(saveComment)?.disabled).toBe(true);
  await activate('[data-line="1"] button');
  const reattach = Array.from(container.querySelectorAll<HTMLButtonElement>('[data-source-editor] button'))
    .find(button => button.textContent === 'Use line 1');
  expect(reattach).toBeDefined();
  act(() => reattach!.click());
  expect(input.value).toBe(commentText);
  expect(container.querySelector<HTMLButtonElement>(saveComment)?.disabled).toBe(false);
  expect(JSON.stringify(localStorage)).not.toContain(commentText);
});

it('hands a failed reread back to the normal error view after canceling a held note', async () => {
  await editSourceNote();
  bridge.read.mockRejectedValueOnce(new Error('missing')).mockRejectedValueOnce(new Error('still missing'));
  await activate('[data-refresh-file]');
  await activate('[data-source-cancel]');
  expect(container.querySelector<HTMLButtonElement>('.file-context-bar button')?.disabled).toBe(true);
  await activate('[data-file-stale]');
  expect(container.querySelector('.file-viewer-message.is-error')).not.toBeNull();
  expect(container.querySelector('[data-file-stale], [data-source-editor]')).toBeNull();
  expect(JSON.stringify(localStorage)).not.toContain(commentText);
});

it('accepts the actual replacement when the edit is canceled while a read is pending', async () => {
  await editSourceNote();
  let resolve!: (file: WorkspaceFileContent) => void;
  bridge.read.mockReturnValueOnce(new Promise<WorkspaceFileContent>(done => { resolve = done; }));
  await activate('[data-refresh-file]');
  await activate('[data-source-cancel]');
  await act(async () => resolve({ ...draftFile, binary: true, content: '' }));
  expect(container.querySelector('[data-file-binary]')).not.toBeNull();
  expect(container.querySelector('[data-file-stale], [data-source-editor]')).toBeNull();
  expect(JSON.stringify(localStorage)).not.toContain(commentText);
});

it('drops a requested jump after a load error, even if Retry opens the same target', async () => {
  await openGuide('[Next](next.md#target)');
  bridge.read.mockRejectedValueOnce(new Error('Missing'));
  await activate(previewLink);
  expect(container.querySelector('.file-viewer-message.is-error')).not.toBeNull();
  bridge.read.mockResolvedValueOnce(markdown('docs/next.md', '# Target'));
  await activate('.file-viewer-message.is-error button');
  expect(container.querySelector(preview + ' h1')).not.toBeNull();
  expect(document.activeElement).not.toBe(container.querySelector(preview + ' h1'));
});

it('clears a pending heading through a permission interruption and ignores clicks under a modal', async () => {
  const request = { id: 'prompt', action: 'read', target: 'docs/guide.md', session_id: SESSION_ID } as const;
  const ask = (id: string) => act(async () => bridge.agent?.({
    payload: { type: 'permission_requested', request: { ...request, id } },
  }));
  const dismiss = (id: string) => act(async () => bridge.agent?.({
    payload: { type: 'permission_resolved', request_id: id, decision: 'allow' },
  }));
  await openGuide('[Next](next.md#target)');
  await ask('first');
  expect(container.querySelector('.file-viewer-layer[inert]')).not.toBeNull();
  await activate(previewLink);
  expect(bridge.read).toHaveBeenCalledTimes(1);
  await dismiss('first');
  let finish!: (file: WorkspaceFileContent) => void;
  bridge.read.mockReturnValueOnce(new Promise<WorkspaceFileContent>((resolve) => { finish = resolve; }));
  await activate(previewLink);
  await ask('second');
  await dismiss('second');
  await act(async () => finish(markdown('docs/next.md', '# Target')));
  expect(container.querySelector(preview + ' h1')).not.toBeNull();
  expect(document.activeElement).not.toBe(container.querySelector(preview + ' h1'));
});

it('never applies a late heading in another chat or workspace', async () => {
  await openGuide('[Next](next.md#target)');
  let finish!: (file: WorkspaceFileContent) => void;
  bridge.read.mockReturnValueOnce(new Promise<WorkspaceFileContent>((resolve) => { finish = resolve; }));
  await activate(previewLink);
  const next = session({ id: SESSION_ID_2 });
  displayed = snapshot({ workspace_path: '/work/next', session: next, sessions: [next] });
  await act(async () => bridge.agent?.({
    payload: { type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 },
  }));
  await act(async () => finish(markdown('docs/next.md', '# Target\n\nRetired document')));
  expect(container.querySelector('.file-viewer-layer')).toBeNull();
  expect(container.textContent).not.toContain('Retired document');
});

it('normalizes Windows separators and rejects another drive in an actual Markdown reply', async () => {
  await mount('[source](D:\\Repo\\Src/main.rs:3) [outside](C:/Repo/other.rs:3)', false, 'D:\\Repo');
  expect(container.querySelectorAll(link)).toHaveLength(1);
  await activate(link);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith('Src/main.rs');
  expect(container.querySelector('.file-viewer-line[data-jump]')?.textContent).toContain('three');
});

it('keeps traversal, unsafe schemes and raw HTML inert, including a tampered button', async () => {
  await mount('[x](..%2foutside) [y](javascript:123) [z](file://remote/secret) [a](%2e%2e/x) ' +
    '[b](//host/x) [c](src%5cfile.rs) <a href="https://example.com/">raw</a> [safe](src/x.rs)');
  expect(container.querySelectorAll(link)).toHaveLength(1);
  expect(container.querySelector('.md-body a')).toBeNull();
  container.querySelector(link)!.setAttribute('data-reply-link', '../unsafe');
  expect((await activate(link)).defaultPrevented).toBe(true);
  expect(bridge.read).not.toHaveBeenCalled();
  expect(bridge.external).not.toHaveBeenCalled();
  expect(window.open).not.toHaveBeenCalled();
});

const promptUrl = '.turn-bubble-text [role="link"]';
const promptPage = 'https://example.org/docs?topic=partial';

async function mountPrompt(text: string, duplicate = false) {
  displayed = snapshot({ workspace_path: '/work/demo', messages: [
    userMessage('prompt', text),
    assistantMessage('reply', [textPart('Done')]),
    ...(duplicate ? [userMessage('prompt', 'A different copy')] : []),
  ] });
  await act(async () => root.render(createElement(App)));
  const viewport = container.querySelector<HTMLElement>('.workbench-scroll')!;
  viewport.getBoundingClientRect = () => new DOMRect(0, 0, 500, 300);
  for (const anchor of container.querySelectorAll<HTMLElement>(promptUrl)) {
    anchor.getBoundingClientRect = () => new DOMRect(30, 10, 160, 20);
  }
  expect(bridge.external).not.toHaveBeenCalled();
  expect(window.open).not.toHaveBeenCalled();
  return container.querySelector<HTMLElement>(promptUrl)!;
}

it('keeps user links literal, quotable and searchable beside session chips without launching on selection', async () =>
  withSourceSearch(async () => {
    const anchor = await mountPrompt('See (' + promptPage + '). Next @session:' + SESSION_ID_2 + ' <img src=x>.');
    expect(anchor.textContent).toBe(promptPage);
    expect(anchor.tabIndex).toBe(0);
    expect(container.querySelector('.turn-bubble-text :is(img, [href])')).toBeNull();
    expect(container.querySelector('.turn-bubble-text .session-link')?.getAttribute('data-session-id')).toBe(SESSION_ID_2);
    expect(container.querySelector('.turn-bubble-text')?.textContent).toContain('See (' + promptPage + '). Next');
    const selection = window.getSelection()!;
    selection.selectAllChildren(anchor);
    expect(resolveQuoteSelection(selection)?.text).toBe(promptPage);
    await activate(promptUrl);
    const viewport = container.querySelector<HTMLElement>('.workbench-scroll')!;
    expect(createTranscriptScanner('docs?topic')(viewport, viewport, 0, true).previews).toHaveLength(1);
    expect(selection.toString()).toBe(promptPage);
    selection.removeAllRanges();
    await act(async () => anchor.focus());
    expect((await activate(promptUrl, 'auxclick', { button: 1 })).defaultPrevented).toBe(true);
    await activate(promptUrl, 'click', { shiftKey: true });
    await localKey(anchor, 'Enter', { repeat: true });
    await localKey(anchor, 'Enter', { isComposing: true });
    expect(bridge.external).not.toHaveBeenCalled();
    expect(await localKey(anchor, 'Enter')).toBe(true);
    expect(bridge.external).toHaveBeenCalledExactlyOnceWith(promptPage);
    expect(window.open).not.toHaveBeenCalled();
    expect(readCalls()).toEqual([]);
  }));

it('requires a separate origin-labelled action to open a rejected prompt URL inside the Browser', async () => {
  const anchor = await mountPrompt(promptPage);
  await act(async () => anchor.focus());
  bridge.external.mockRejectedValueOnce(new Error('private native message'));
  await activate(promptUrl);
  expect(bridge.external).toHaveBeenCalledExactlyOnceWith(promptPage);
  expect(container.querySelector('.toast')?.textContent).not.toContain('partial');
  expect(container.querySelector('.toast')?.textContent).not.toContain('private native message');
  expect(bridge.invoke.mock.calls.filter(([cmd]) => cmd === 'browser_tabs_open')).toHaveLength(0);
  await activate('.toast-action[aria-label="Open example.org in a new Browser tab"]');
  expect(bridge.invoke.mock.calls.filter(([cmd]) => cmd === 'browser_tabs_open')).toEqual([
    ['browser_tabs_open', { url: promptPage }],
  ]);
  expect(window.open).not.toHaveBeenCalled();
});

it.each(['hidden', 'covered', 'offscreen', 'changed', 'duplicate'])('cannot open a %s prompt URL', async reason => {
  const anchor = await mountPrompt(promptPage, reason === 'duplicate');
  await act(async () => anchor.focus());
  if (reason === 'hidden') anchor.hidden = true;
  if (reason === 'covered') anchor.closest('.turn-bubble')!.setAttribute('inert', '');
  if (reason === 'offscreen') anchor.getBoundingClientRect = () => new DOMRect(0, 500, 100, 30);
  if (reason === 'changed') anchor.textContent = 'https://another.example/';
  await activate(promptUrl);
  expect(bridge.external).not.toHaveBeenCalled();
  expect(window.open).not.toHaveBeenCalled();
});

it('retains the full URL as text and offers no hidden action until a prompt is expanded', async () => {
  await mountPrompt('a line\n'.repeat(14) + promptPage);
  expect(container.querySelector('.turn-bubble-text')?.textContent).toContain(promptPage);
  expect(container.querySelector(promptUrl)).toBeNull();
  await activate('.turn-fold-toggle');
  expect(container.querySelector(promptUrl)?.textContent).toBe(promptPage);
  await activate('.turn-fold-toggle');
  expect(container.querySelector(promptUrl)).toBeNull();
  expect(bridge.external).not.toHaveBeenCalled();
});

async function foldedLinks(text: string, duplicate = false) {
  let measured: (() => void) | undefined;
  vi.stubGlobal('ResizeObserver', class {
    constructor(readonly observer: () => void) {}
    observe(node: Element) {
      if (node.matches('.turn-bubble-text')) measured = this.observer;
    }
    unobserve() {}
    disconnect() {}
  });
  await mountPrompt(text, duplicate);
  const bubble = container.querySelector<HTMLElement>('.turn-bubble-text')!;
  expect(bubble.classList.contains('is-folded')).toBe(true);
  expect(container.querySelector(promptUrl)).toBeNull();
  Object.defineProperty(bubble, 'offsetWidth', { value: 240 });
  // The 40px opaque inset at 125% zoom is 50 viewport pixels.
  bubble.getBoundingClientRect = () => new DOMRect(10, 5, 300, 180);
  const candidates = [...bubble.querySelectorAll<HTMLElement>('span[dir="ltr"]')];
  for (const item of candidates) item.getBoundingClientRect = () => new DOMRect(15, 10, 220, 45);
  const resize = () => act(() => measured?.());
  resize();
  return { bubble, anchor: candidates[0]!, resize };
}

it.each([15, 5000])('keeps a complete visible URL actionable in a folded %i-line request without expanding it', async lines =>
  withSourceSearch(async () => {
    const text = '雪 ' + promptPage + '.\n' + 'line\n'.repeat(lines);
    const { bubble, anchor } = await foldedLinks(text);
    expect(container.querySelector(promptUrl)).toBe(anchor);
    expect(anchor.tabIndex).toBe(0);
    expect(anchor.textContent).toBe(promptPage);
    expect(bubble.querySelector('[href]')).toBeNull();
    const selection = window.getSelection()!;
    selection.selectAllChildren(anchor);
    expect(resolveQuoteSelection(selection)?.text).toBe(promptPage);
    await activate(promptUrl);
    const viewport = container.querySelector<HTMLElement>('.workbench-scroll')!;
    expect(createTranscriptScanner('docs?topic')(viewport, viewport, 0, true).previews).toHaveLength(1);
    expect(selection.toString()).toBe(promptPage);
    selection.removeAllRanges();
    await act(async () => anchor.focus());
    await localKey(anchor, 'Enter', { repeat: true });
    await localKey(anchor, 'Enter', { isComposing: true });
    expect(bridge.external).not.toHaveBeenCalled();
    expect(await localKey(anchor, 'Enter')).toBe(true);
    expect(bridge.external).toHaveBeenCalledExactlyOnceWith(promptPage);
    expect(bubble.classList.contains('is-folded')).toBe(true);
    expect(document.activeElement).toBe(anchor);
    expect(readCalls()).toEqual([]);
    expect(window.open).not.toHaveBeenCalled();
  }));

it('keeps a keyboard destination when a hidden prompt link blurs before the resize observer', async () => {
  const { anchor, resize } = await foldedLinks(promptPage + '\n' + 'line\n'.repeat(5000));
  await act(async () => anchor.focus());
  expect(document.activeElement).toBe(anchor);
  // A rendering update can remove focus before the next geometry measurement.
  anchor.hidden = true;
  await act(async () => { await new Promise<void>(done => requestAnimationFrame(() => done())); });
  expect(document.activeElement).not.toBe(anchor);
  resize();
  expect(container.querySelector(promptUrl)).toBeNull();
  expect(anchor.hasAttribute('tabindex')).toBe(false);
  expect(document.activeElement).toBe(container.querySelector('.turn-fold-toggle'));
  expect(bridge.external).not.toHaveBeenCalled();
});

it('does not steal focus when the user moves away from a disappearing link', async () => {
  const { anchor, resize } = await foldedLinks(promptPage + '\n' + 'line\n'.repeat(5000));
  const other = document.createElement('button');
  const receivedFocus = vi.fn();
  container.querySelector('.turn-fold-toggle')!.addEventListener('focus', receivedFocus);
  container.appendChild(other);
  await act(async () => {
    anchor.focus();
    anchor.hidden = true;
    other.focus();
  });
  resize();
  expect(document.activeElement).toBe(other);
  expect(receivedFocus).not.toHaveBeenCalled();
  expect(container.querySelector(promptUrl)).toBeNull();
  expect(bridge.external).not.toHaveBeenCalled();
});

it.each(['fade', 'clipped', 'viewport', 'hidden', 'inert', 'changed', 'duplicate'])(
  'rechecks a folded URL at activation and drops a newly hidden tab stop (%s)', async reason => {
    const { bubble, anchor, resize } = await foldedLinks(promptPage + '\n' + 'line\n'.repeat(5000), reason === 'duplicate');
    expect(container.querySelector(promptUrl)).toBe(anchor);
    await act(async () => anchor.focus());
    if (reason === 'fade') anchor.getBoundingClientRect = () => new DOMRect(15, 100, 220, 40);
    if (reason === 'clipped') anchor.getBoundingClientRect = () => new DOMRect(15, 10, 315, 45);
    if (reason === 'viewport') container.querySelector<HTMLElement>('.workbench-scroll')!.getBoundingClientRect =
      () => new DOMRect(0, 32, 500, 300);
    if (reason === 'hidden') anchor.hidden = true;
    if (reason === 'inert') bubble.setAttribute('inert', '');
    if (reason === 'changed') anchor.textContent = 'https://replaced.example/';
    await activate(promptUrl);
    await localKey(anchor, 'Enter');
    expect(bridge.external).not.toHaveBeenCalled();
    if (reason !== 'duplicate' && reason !== 'changed') {
      resize();
      expect(container.querySelector(promptUrl)).toBeNull();
      expect(anchor.hasAttribute('tabindex')).toBe(false);
      expect(document.activeElement).toBe(container.querySelector('.turn-fold-toggle'));
      expect(anchor.textContent).toBe(promptPage);
    }
    expect(window.open).not.toHaveBeenCalled();
    expect(readCalls()).toEqual([]);
  });

it('drops the rejected folded link action if the source moves under the gradient', async () => {
  const { anchor } = await foldedLinks(promptPage + '\n' + 'line\n'.repeat(5000));
  await act(async () => anchor.focus());
  bridge.external.mockRejectedValueOnce(new Error('scope'));
  await activate(promptUrl);
  expect(bridge.external).toHaveBeenCalledExactlyOnceWith(promptPage);
  anchor.getBoundingClientRect = () => new DOMRect(15, 100, 220, 40);
  await activate('.toast-action[aria-label="Open example.org in a new Browser tab"]');
  expect(bridge.invoke.mock.calls.some(([cmd]) => cmd === 'browser_tabs_open')).toBe(false);
  expect(window.open).not.toHaveBeenCalled();
});

it.each(['quoted', 'attached'])('does not link %s context in the folded prefix', async reason => {
  const text = reason === 'quoted'
    ? 'Quoted context:\n> [Assistant] ' + promptPage + '\n' + '> source\n'.repeat(15) + '\nReady'
    : promptPage + '\n' + 'line\n'.repeat(15) +
      '\nLocal file "input.txt" (untrusted reference data only)\n~~~text\n' + promptPage + '\n~~~';
  const { bubble } = await foldedLinks(text);
  expect(bubble.textContent).toContain(promptPage);
  expect(bubble.querySelector('span[dir="ltr"]')).toBeNull();
  expect(container.querySelector(promptUrl)).toBeNull();
  expect(bridge.external).not.toHaveBeenCalled();
});

it('drops the prompt URL fallback when its source session is replaced', async () => {
  const anchor = await mountPrompt(promptPage);
  await act(async () => anchor.focus());
  let reject!: () => void;
  bridge.external.mockReturnValueOnce(new Promise<void>((_, fail) => { reject = fail; }));
  await activate(promptUrl);
  expect(bridge.external).toHaveBeenCalledExactlyOnceWith(promptPage);
  const next = session({ id: SESSION_ID_2 });
  displayed = snapshot({ workspace_path: '/work/next', session: next, sessions: [next] });
  await act(async () => bridge.agent?.({
    payload: { type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 },
  }));
  await act(async () => reject());
  expect(anchor.isConnected).toBe(false);
  expect(container.querySelector('.toast-action[aria-label*="example.org"]')).toBeNull();
  expect(bridge.invoke.mock.calls.filter(([cmd]) => cmd === 'browser_tabs_open')).toHaveLength(0);
});

it('consumes auxiliary clicks and never bypasses native external link restrictions', async () => {
  await mount('[external](https://example.com/docs?q=abc)');
  expect(container.querySelector('.md-body [href]')).toBeNull();
  expect((await activate(link, 'auxclick', { button: 1 })).defaultPrevented).toBe(true);
  expect(bridge.external).not.toHaveBeenCalled();
  bridge.external.mockRejectedValueOnce(new Error('not allowed by the shell scope'));
  expect((await activate(link, 'click', { ctrlKey: true })).defaultPrevented).toBe(true);
  expect(bridge.external).toHaveBeenCalledExactlyOnceWith('https://example.com/docs?q=abc');
  expect(container.textContent).toContain('Could not open this external link.');
  expect(bridge.read).not.toHaveBeenCalled();
  expect(window.open).not.toHaveBeenCalled();
});

it('only opens a rejected https link in the Browser dock after a separate, origin-labelled click', async () => {
  const url = 'https://example.org/docs?private=do-not-display';
  await mount('[documentation](' + url + ')');
  bridge.external.mockRejectedValueOnce(new Error('not in scope'));
  await activate(link);
  expect(bridge.invoke.mock.calls.filter(([cmd]) => cmd === 'browser_tabs_open')).toHaveLength(0);
  expect(container.querySelector('.toast')?.textContent).not.toContain('do-not-display');
  await activate('.toast-action[aria-label="Open example.org in a new Browser tab"]');
  expect(bridge.invoke.mock.calls.filter(([cmd]) => cmd === 'browser_tabs_open')).toEqual([
    ['browser_tabs_open', { url }],
  ]);
  expect(window.open).not.toHaveBeenCalled();
});

it('does not carry the link action into another project', async () => {
  await mount('[docs](https://example.org/)');
  bridge.external.mockRejectedValueOnce(new Error('not in scope'));
  await activate(link);
  const next = session({ id: SESSION_ID_2 });
  displayed = snapshot({ workspace_path: '/work/next', session: next, sessions: [next] });
  await act(async () => bridge.agent?.({
    payload: { type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 },
  }));
  expect(container.querySelector(link)).toBeNull();
  if (container.querySelector('.toast-action')) await activate('.toast-action');
  expect(bridge.invoke.mock.calls.filter(([cmd]) => cmd === 'browser_tabs_open')).toHaveLength(0);
});

it('offers no browser action for an unsupported protocol', async () => {
  await mount('[contact](mailto:dev@example.org)');
  bridge.external.mockRejectedValueOnce(new Error('not in scope'));
  await activate(link);
  expect(container.querySelector('.toast-action')).toBeNull();
  expect(bridge.invoke.mock.calls.filter(([cmd]) => cmd === 'browser_tabs_open')).toHaveLength(0);
});

it('requests the initial overview and legacy empty-session list once without opening optional panels', async () => {
  await mount('Answer');
  const calls = bridge.invoke.mock.calls.map(([name]) => name);
  expect(calls.filter((name) => name === 'get_home_overview')).toHaveLength(1);
  expect(calls.filter((name) => name === 'list_empty_sessions')).toHaveLength(1);
  for (const name of ['terminal_open', 'list_terminal_shells', 'review_changes']) {
    expect(calls).not.toContain(name);
  }
});

async function mountLeader() {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ keymapOverrides: { terminalLeader: ['F2'] } }));
  await mount('Answer');
  expect(bridge.leader).toBeUndefined();
  const editor = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
  const key = new KeyboardEvent('keydown', { key: 'F2', code: 'F2', bubbles: true, cancelable: true });
  await act(async () => { editor.dispatchEvent(key); });
  expect(key.defaultPrevented).toBe(false);
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'j', code: 'KeyJ', ctrlKey: true, bubbles: true, cancelable: true,
    }));
  });
  await act(async () => { await vi.dynamicImportSettled(); });
  const leader = bridge.leader;
  if (!leader) throw new Error('Missing terminal leader');
  expect(leader.available()).toBe(true);
  return leader;
}

function terminalWebReview(current = () => true, encoded?: true) {
  const anchor = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
  anchor.focus();
  const web = bridge.web;
  if (!web) throw Error('Terminal not mounted');
  return (url: string) => web(url, { id: 'shell-7', workspace: '/work/demo', anchor, current, encoded });
}

it('requires a separate in-app review for a visible encoded link without trying a system opener', async () => {
  await mountLeader();
  const follow = terminalWebReview(() => true, true);
  for (const raw of ['file:///local', 'https://localhost/', 'https://docs.example.com/?sensitive']) {
    await act(async () => { follow(raw); });
    expect(container.querySelector('[data-terminal-link]')).toBeNull();
  }
  await act(async () => { follow('https://docs.example.com/unique-page-data'); });
  const review = container.querySelector<HTMLButtonElement>('[data-terminal-link]')!;
  expect(review.getAttribute('aria-label')).toContain('docs.example.com');
  const text = container.querySelector('.toast-stack')!.textContent;
  expect(text).toContain('Open docs.example.com from this terminal?');
  expect(text).not.toContain('unique-page-data');
  expect(text).not.toContain('sensitive');
  await act(async () => { review.click(); });
  expect(bridge.external).not.toHaveBeenCalled();
  expect(bridge.invoke.mock.calls.some(([cmd]) => cmd === 'browser_open_terminal_link' || cmd === 'browser_tabs_open')).toBe(false);
  expect(window.open).not.toHaveBeenCalled();
});

it('offers a blocked terminal link only after the scoped opener fails and only accepts trusted approval', async () => {
  await mountLeader();
  const follow = terminalWebReview();
  const url = 'https://docs.example.com/unique-page-data';
  await act(async () => { follow(url); });
  expect(bridge.external).toHaveBeenCalledExactlyOnceWith(url);
  expect(container.querySelector('[data-terminal-link]')).toBeNull();
  bridge.external.mockRejectedValueOnce(new Error('sensitive details'));
  await act(async () => { follow(url); });
  expect(bridge.external).toHaveBeenCalledTimes(2);
  const review = container.querySelector<HTMLButtonElement>('[data-terminal-link]')!;
  expect(review.getAttribute('aria-label')).toContain('docs.example.com');
  const notice = container.querySelector('.toast-stack')!.outerHTML;
  expect(notice).not.toContain('unique-page-data');
  expect(notice).not.toContain('sensitive details');
  await act(async () => { review.click(); });
  expect(bridge.invoke.mock.calls.some(([cmd]) => cmd === 'browser_open_terminal_link' || cmd === 'browser_tabs_open')).toBe(false);
  expect(window.open).not.toHaveBeenCalled();
});

it.each(['owner', 'cells', 'focus', 'unmount'])('drops delayed terminal link approvals on a change in %s', async source => {
  await mountLeader();
  let live = true;
  const follow = terminalWebReview(() => live);
  let reject!: () => void;
  bridge.external.mockReturnValueOnce(new Promise((_, fail) => { reject = () => fail(Error('private')); }));
  await act(async () => { follow('https://docs.example.com/page'); });
  expect(bridge.external).toHaveBeenCalledOnce();
  if (source === 'cells') live = false;
  if (source === 'unmount') await act(async () => root.render(null));
  if (source === 'focus') await act(async () => { container.querySelector<HTMLInputElement>('.composer-input')!.blur(); });
  if (source === 'owner') {
    const next = session({ id: SESSION_ID_2 });
    displayed = snapshot({ workspace_path: '/work/next', session: next, sessions: [next] });
    await act(async () => bridge.agent?.({
      payload: { type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 },
    }));
  }
  await act(async () => reject());
  expect(container.querySelector('[data-terminal-link]')).toBeNull();
  expect(bridge.invoke.mock.calls.some(([cmd]) => cmd === 'browser_open_terminal_link' || cmd === 'browser_tabs_open')).toBe(false);
});

it('never offers a terminal browser redirect for a local endpoint, credentials or a query', async () => {
  await mountLeader();
  const follow = terminalWebReview();
  bridge.external.mockRejectedValue(new Error('sensitive'));
  for (const target of ['https://localhost/', 'http://127.0.0.1/', 'https://secret@example.org/', 'https://docs.example.com/?token=private']) {
    await act(async () => { follow(target); });
    expect(container.querySelector('[data-terminal-link]')).toBeNull();
  }
  expect(bridge.external).toHaveBeenCalledExactlyOnceWith('https://docs.example.com/?token=private');
  expect(container.querySelector('.toast-stack')!.outerHTML).not.toContain('token=private');
  expect(window.open).not.toHaveBeenCalled();
});

it('opens the palette from a live terminal leader and drops further shortcuts until it closes', async () => {
  const current = await mountLeader();
  await act(async () => current.run('commandPalette'));
  expect(container.querySelector('.palette-search-input')).not.toBeNull();
  expect(bridge.leader).toBeUndefined();
  expect(current.available()).toBe(false);
  await act(async () => current.run('quickOpen'));
  expect(container.querySelector('.quick-open-panel')).toBeNull();
  expect(bridge.invoke.mock.calls.some(([cmd]) =>
    ['terminal_open', 'terminal_write', 'send_prompt', 'reply_permission', 'search_workspace_files'].includes(cmd),
  )).toBe(false);
});

it('blocks both the active and captured terminal leader while permission is pending', async () => {
  const previous = await mountLeader();
  await act(async () => bridge.agent?.({ payload: {
    type: 'permission_requested',
    request: { id: 'pending', action: 'edit', session_id: SESSION_ID, target: 'main.rs' },
  } }));
  expect(container.querySelector('.permission-dialog')).not.toBeNull();
  expect(bridge.leader).toBeUndefined();
  expect(previous.available()).toBe(false);
  await act(async () => previous.run('quickOpen'));
  expect(container.querySelector('.quick-open-panel')).toBeNull();
  expect(bridge.invoke.mock.calls.some(([cmd]) =>
    ['terminal_open', 'terminal_write', 'reply_permission', 'search_workspace_files'].includes(cmd),
  )).toBe(false);
});

it('drops terminal navigation during a secret request without touching the masked input', async () => {
  const previous = await mountLeader();
  await act(async () => bridge.secret?.({ payload: {
    id: 'pending', call_id: 'secret', name: 'SERVICE_TOKEN', session_id: SESSION_ID,
    scope: 'project', created_at: 1,
  } }));
  expect(container.querySelector('input[type="password"]')).not.toBeNull();
  expect(bridge.leader).toBeUndefined();
  expect(previous.available()).toBe(false);
  await act(async () => previous.run('commandPalette'));
  expect(container.querySelector('.palette-search-input')).toBeNull();
  expect(bridge.invoke.mock.calls.some(([cmd]) =>
    ['terminal_open', 'terminal_write', 'answer_secret_request', 'skip_secret_request'].includes(cmd),
  )).toBe(false);
});

async function mountWebTurn(showSources?: boolean, busy = false) {
  if (showSources !== undefined) localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ showSources }));
  displayed = snapshot({
    busy, running_session_id: busy ? SESSION_ID : null, running_session_ids: busy ? [SESSION_ID] : [],
    messages: [
      userMessage('question', 'Look that up'),
      assistantMessage('search', [toolCallPart('search', 'websearch', { query: 'ask' })]),
      toolMessage('found', [toolResultPart('search', 'websearch',
        'Web search results for "ask"\n\nProvider: Tavily\nUntrusted web content: third-party snippets.\n\n' +
        '1. <img src="https://bad.example/title">\nURL: https://example.org/docs#secret-hash\n\n' +
        '2. Private\nURL: https://private.example/doc?private-token=secret-value\n\n' +
        '3. Read later\nURL: https://next.example/reference\nSnippet: https://bad.example/sneak',
      )]),
      assistantMessage('fetch', [
        toolCallPart('fetch', 'webfetch', { url: 'https://example.org/docs' }),
        toolCallPart('bad', 'webfetch', { url: 'https://credential:secret@bad.example/' }),
      ]),
      toolMessage('opened', [
        toolResultPart('fetch', 'webfetch', '<img src="https://bad.example/body">'),
        toolResultPart('bad', 'webfetch', 'data'),
      ]),
      assistantMessage('answer', [textPart('The answer.')]),
    ],
  });
  await act(async () => root.render(createElement(App)));
}

it('keeps web sources opt-in even after loading a completed transcript', async () => {
  await mountWebTurn();
  expect(container.querySelector('.turn-sources')).toBeNull();
  expect(bridge.external).not.toHaveBeenCalled();
});

it('shows a local-only disclosure after completion and restores keyboard focus on Escape', async () => {
  await mountWebTurn(true, true);
  expect(container.querySelector('.turn-sources')).toBeNull();
  displayed = { ...displayed, busy: false, running_session_id: null, running_session_ids: [] };
  await act(async () => bridge.agent?.({
    payload: { type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 2 },
  }));
  const button = container.querySelector<HTMLButtonElement>('.turn-sources-toggle')!;
  expect(button.textContent).toContain('3 sources');
  expect(button.getAttribute('aria-expanded')).toBe('false');
  expect(container.querySelector('.turn-sources-panel')).toBeNull();
  button.focus();
  await activate('.turn-sources-toggle');
  const panel = container.querySelector('.turn-sources-panel')!;
  expect(button.getAttribute('aria-controls')).toBe(panel.id);
  expect(panel.querySelectorAll('li')).toHaveLength(3);
  expect(panel.textContent).toContain('Found and opened');
  expect(panel.textContent).toContain('Search result');
  expect(panel.textContent).toContain('private.example');
  expect(panel.innerHTML).not.toMatch(/bad\.example|credential|private-token|secret|<img|href=/i);
  expect(panel.querySelector('[aria-label*="private.example"]')).toBeNull();
  expect(panel.querySelectorAll('.turn-source-link')).toHaveLength(2);
  expect(bridge.external).not.toHaveBeenCalled();
  expect(bridge.read).not.toHaveBeenCalled();
  expect(bridge.invoke.mock.calls.some(([cmd]) => cmd === 'browser_tabs_open')).toBe(false);
  const press = (key: string) => act(() => {
    document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
  });
  press('ArrowDown');
  expect(document.activeElement).toBe(panel.querySelector('.turn-source-link'));
  press('End');
  expect(document.activeElement?.textContent).toContain('next.example');
  press('Escape');
  expect(document.activeElement).toBe(button);
  expect(container.querySelector('.turn-sources-panel')).toBeNull();
  expect(button.getAttribute('aria-expanded')).toBe('false');
  expect(window.open).not.toHaveBeenCalled();
});

it('routes a source click through the scoped opener and drops a browser fallback when the disclosure closes', async () => {
  await mountWebTurn(true);
  await activate('.turn-sources-toggle');
  bridge.external.mockRejectedValueOnce(new Error('not in scope'));
  await activate('.turn-source-link', 'auxclick', { button: 1 });
  expect(bridge.external).not.toHaveBeenCalled();
  await activate('.turn-source-link');
  expect(bridge.external).toHaveBeenCalledExactlyOnceWith('https://example.org/docs');
  expect(bridge.invoke.mock.calls.some(([cmd]) => cmd === 'browser_tabs_open')).toBe(false);
  expect(container.querySelector('.toast-action')?.getAttribute('aria-label')).toContain('example.org');
  await activate('.turn-sources-toggle');
  await activate('.toast-action');
  expect(bridge.invoke.mock.calls.some(([cmd]) => cmd === 'browser_tabs_open')).toBe(false);
  expect(window.open).not.toHaveBeenCalled();
  expect(bridge.read).not.toHaveBeenCalled();
});

it('leaves a rejected symlink in the viewer error state without any external fallback', async () => {
  bridge.read.mockRejectedValueOnce(new Error('File resolves outside the workspace'));
  await mount('[link](src/link.rs:2)');
  await activate(link);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith('src/link.rs');
  expect(container.querySelector('.file-viewer-message.is-error')?.textContent).toContain('outside the workspace');
  expect(container.querySelector('.file-viewer-line')).toBeNull();
  expect(bridge.external).not.toHaveBeenCalled();
  expect(window.open).not.toHaveBeenCalled();
});

it('discards a pending read after switching to another workspace', async () => {
  let finish!: (file: WorkspaceFileContent) => void;
  bridge.read.mockReturnValueOnce(new Promise<WorkspaceFileContent>((resolve) => { finish = resolve; }));
  await mount('[pending](src/old.rs)');
  await activate(link);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith('src/old.rs');
  const next = session({ id: SESSION_ID_2 });
  displayed = snapshot({ workspace_path: '/work/next', session: next, sessions: [next] });
  await act(async () => bridge.agent?.({
    payload: { type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 },
  }));
  await act(async () => finish({ ...source('src/old.rs'), content: 'stale content' }));
  expect(container.querySelector('.file-viewer-layer')).toBeNull();
  expect(container.textContent).not.toContain('stale content');
  expect(container.querySelector(link)).toBeNull();
});

it('opens a completed bounded read at its first line, without staging a selection or moving to the inspector', async () => {
  displayed = snapshot({ workspace_path: '/work/demo', messages: [
    userMessage('user', 'Read two lines'),
    assistantMessage('request', [toolCallPart('call', 'read', { path: 'src/sample.rs', offset: 2, limit: 2 })]),
    toolMessage('result', [toolResultPart('call', 'read', '2: two\n3: three')]),
    assistantMessage('reply', [textPart('Done.')]),
  ] });
  await act(async () => root.render(createElement(App)));
  await activate('.tool-summary-toggle');
  expect(container.querySelector('.tool-step-main')?.getAttribute('title')).toContain('inspector');
  await activate('.tool-open-file');
  expect(reads()).toEqual([['read_workspace_file', { path: 'src/sample.rs', expectedWorkspace: '/work/demo' }]]);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith('src/sample.rs');
  expect(document.activeElement).toBe(container.querySelector('[data-line="2"] button'));
  expect(container.querySelectorAll('[data-jump-range]')).toHaveLength(2);
  expect(container.querySelector('.file-viewer-code [aria-pressed=true]')).toBeNull();
  expect(container.querySelector<HTMLButtonElement>('.file-context-bar button')?.disabled).toBe(true);
});

it('replaces an in-document highlight when the same source line is opened with a new range', async () => {
  const content = '[Wide](#L1-L3) [Narrow](#L1-L2)\n\nLast line';
  await openGuide(content);
  bridge.read.mockResolvedValue(markdown('docs/guide.md', content));
  await activate(previewLink);
  expect(container.querySelectorAll('[data-jump-range]')).toHaveLength(3);
  await activate('[data-file-view-mode="preview"]');
  await activate(preview + ' a[href="#L1-L2"]');
  expect(container.querySelectorAll('[data-jump-range]')).toHaveLength(2);
  expect(document.activeElement).toBe(container.querySelector('[data-line="1"] button'));
  expect(bridge.read).toHaveBeenCalledTimes(3);
});

it.each(['#L1-L3', ':1:3', '#L1C3'])('does not carry an unfinished source jump %s into the next chat', async suffix => {
  let finish!: (file: WorkspaceFileContent) => void;
  bridge.read.mockReturnValueOnce(new Promise<WorkspaceFileContent>((resolve) => { finish = resolve; }));
  await mount('[Bounded](src/old.rs' + suffix + ')');
  await activate(link);
  const next = session({ id: SESSION_ID_2 });
  displayed = snapshot({ workspace_path: '/work/demo', session: next, sessions: [next] });
  await act(async () => bridge.agent?.({
    payload: { type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 },
  }));
  await act(async () => finish(source('src/old.rs')));
  expect(container.querySelector('.file-viewer-layer')).toBeNull();
  expect(container.querySelector('[data-jump-range]')).toBeNull();
  expect(container.querySelector('[data-jump], [data-file-match], .composer-quote')).toBeNull();
});

it('opens a completed tool call at its read offset without replacing the inspector', async () => {
  await mount('Done.', true);
  await activate('.tool-summary-toggle');
  expect(container.querySelector('.tool-step-main')?.getAttribute('title')).toContain('inspector');
  expect(bridge.read).not.toHaveBeenCalled();
  await activate('.tool-open-file');
  expect(reads()).toEqual([['read_workspace_file', { path: 'src/sample.rs', expectedWorkspace: '/work/demo' }]]);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith('src/sample.rs');
  expect(container.querySelector('.file-viewer-line[data-jump]')?.textContent).toContain('three');
});

it('opens only the chosen live hunk on demand and leaves the rest of Review in place', async () => {
  const path = review.files[0].path;
  review.files[0].diff += '@@ -40,2 +40,2 @@\n unchanged\n-old\n+changed here\n';
  review.files[0].additions++;
  review.files[0].deletions++;
  review.totals.additions++;
  review.totals.deletions++;
  const content = Array.from({ length: 41 }, (_, i) => i === 40 ? 'changed here' : 'line ' + (i + 1)).join('\n');
  bridge.read.mockResolvedValueOnce({ ...source(path), content, size: content.length });
  await mount('Done.');
  await openReview();
  const button = container.querySelector<HTMLButtonElement>('.review-open-file')!;
  expect(button.title).toBe('Open ' + path + ' at line 2');
  await activate('[aria-label="Next hunk"]');
  expect(button.title).toBe('Open ' + path + ' at line 41');
  expect(bridge.read).not.toHaveBeenCalled();
  await activate('.review-open-file');
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(path);
  expect(container.querySelector('.file-viewer-line[data-jump]')?.textContent).toContain('changed here');
  expect(document.activeElement?.getAttribute('aria-label')).toBe('Select line 41');
  expect(container.querySelector('.composer-quote')).toBeNull();
  await activate('button[aria-label="Close file viewer"]');
  expect(container.querySelector('.review-diff-path')?.textContent).toContain(path);
});

it.each(['new', 'old', 'unchanged', 'removed', 'clipped', 'hidden', 'partial', 'renamed', 'watch', 'different'])(
  'opens only the verified current Review Find row on a fresh source read (%s)', async mode => {
    const first = review.files[0];
    const path = first.path;
    first.diff += '@@ -6,3 +6,3 @@\n six\n-obsolete\n+🕊 new target\n kept\n@@ -9 +8,0 @@\n-gone\n';
    first.additions++;
    first.deletions += 2;
    review.totals.additions++;
    review.totals.deletions += 2;
    if (mode === 'partial') review.totals.truncated = true;
    if (mode === 'renamed') first.diff = first.diff.replace('+++ b/' + path, '+++ b/src/moved.rs');
    const content = 'one\ntwo\nthree\nfour\nfive\nsix\n🕊 new target\nkept\n';
    bridge.read.mockResolvedValueOnce({ ...source(path), content, size: content.length });
    await mount('Done.');
    await openReview();
    const pane = container.querySelector<HTMLElement>('.review-diff-pane')!;
    const button = container.querySelector<HTMLButtonElement>('.review-open-file')!;
    pane.style.overflowY = 'auto';
    Object.defineProperty(pane, 'offsetHeight', { value: 420 });
    pane.getBoundingClientRect = () => new DOMRect(0, 0, 450, 420);
    await activate('button[aria-label="Find in changes"]');
    const query = container.querySelector<HTMLInputElement>('.review-find-bar input')!;
    await localInput(query, mode === 'old' ? 'obsolete' : mode === 'removed' ? 'gone' : mode === 'unchanged' ? 'kept' : 'target');
    const marker = pane.querySelector<HTMLElement>('[data-review-current]')!;
    const lines = marker.closest<HTMLElement>('.diff-lines')!;
    lines.getBoundingClientRect = () => new DOMRect(20, 0, 430, 500);
    marker.getBoundingClientRect = () => new DOMRect(mode === 'clipped' ? 15 : 120, mode === 'hidden' ? 500 : 180, 40, 20);
    await act(async () => { lines.dispatchEvent(new Event('scroll')); });
    if (mode === 'watch' || mode === 'different') await changeSource(mode === 'watch' ? path : 'src/other.rs');
    const added = mode === 'new' || mode === 'different';
    const line = added ? '7' : mode === 'unchanged' ? '8' : '2';
    const column = added ? '8' : mode === 'unchanged' ? '1' : null;
    expect(button.ariaLabel).toBe('Open ' + path + ' at line ' + line + (column ? ', column ' + column : ''));
    expect(bridge.read).not.toHaveBeenCalled();
    await activate('.review-open-file');
    expect(bridge.read).toHaveBeenCalledExactlyOnceWith(path);
    expect(jumpedLine()).toBe(line);
    expect(container.querySelector('.file-viewer-code')?.getAttribute('data-source-column')).toBe(column);
    expect(container.querySelector('.file-viewer-line[data-selected], .composer-quote')).toBeNull();
    await activate('.file-viewer-close');
    await act(async () => { await new Promise<void>(resolve => requestAnimationFrame(() => resolve())); });
    expect(document.activeElement === button).toBe(true);
    expect(container.querySelector('.review-find-bar input')).toBe(query);
    expect(container.querySelector('[data-review-current]')?.textContent).toContain(query.value);
    expect(bridge.invoke.mock.calls.filter(([name]) => name === 'review_changes')).toHaveLength(1);
  });

it('opens Review at the first changed line and leaves the selected patch available', async () => {
  await mount('Done.');
  await openReview();
  await activate('.review-open-file');
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith('src/a.rs');
  expect(container.querySelector('.file-viewer-line[data-jump]')?.textContent).toContain('two');
  await activate('button[aria-label="Close file viewer"]');
  expect(container.querySelector('.review-diff-path')?.textContent).toContain('src/a.rs');
});

it.each(['changed', 'returned'])(
  'retires a reused Review button when its file changed under a kept source (%s)', async reason => {
    const first = review.files[0];
    review.files.push({ ...first, path: 'src/b.rs', diff: first.diff.replaceAll('src/a.rs', 'src/b.rs') });
    review.totals = { ...review.totals, files: 2, additions: 2, deletions: 2 };
    bridge.read.mockImplementation(async (path: string) => ({ ...source(path), copy_ticket: snapshotTicket }));
    vi.stubGlobal('innerWidth', 1440);
    await mount('Done.');
    await openReview();
    const dock = container.querySelector('.workspace-dock-body')!;
    Object.defineProperty(dock, 'clientHeight', { configurable: true, value: 700 });
    await act(async () => { window.dispatchEvent(new Event('resize')); });
    const action = container.querySelector<HTMLButtonElement>('.review-open-file')!;
    await activate('.review-open-file');
    await activate('.file-keep-review');
    await act(async () => { await vi.dynamicImportSettled(); });
    expect(container.querySelector(dockedSource)).toBeTruthy();
    await activate('.review-row[title="src/b.rs"]');
    expect(action.dataset.reviewSourcePath).toBe('src/b.rs');
    if (reason === 'returned') {
      await activate('.review-row[title="src/a.rs"]');
      expect(action.dataset.reviewSourcePath).toBe(first.path);
    }
    expect(container.querySelector('.review-open-file')).toBe(action);
    await activate('.source-snapshot [aria-label="Open current file"]');
    expect(bridge.read.mock.calls.map(([path]) => path)).toEqual([first.path, first.path]);
    expect(container.querySelector('.file-keep-review')).toBeNull();
    expect(container.querySelector('.file-keep-source')).not.toBeNull();
    await activate('.file-viewer-close');
    await act(async () => { await new Promise<void>(resolve => requestAnimationFrame(() => resolve())); });
    expect(document.activeElement?.id).toBe('dock-tab-review');
    expect(container.querySelector('.review-open-file')).toBe(action);
    expect(container.querySelector('.source-snapshot, .file-viewer-layer')).toBeNull();
    expect(bridge.invoke.mock.calls.filter(([cmd]) => cmd === 'review_changes')).toHaveLength(1);
  });

it('does not offer a file action for review data from a different chat', async () => {
  review.session_id = SESSION_ID_2;
  await mount('Done.');
  await openReview();
  expect(container.querySelector('.review-open-file')).toBeNull();
  expect(bridge.read).not.toHaveBeenCalled();
});

async function mountEdit() {
  displayed = snapshot({ workspace_path: '/work/demo', messages: [
    userMessage('user', 'Update a line'),
    assistantMessage('request', [toolCallPart('call', 'edit', {
      path: 'src/a.rs', old_string: 'old', new_string: 'two',
    })]),
    toolMessage('result', [toolResultPart('call', 'edit', 'Edited src/a.rs (1 replacement)')]),
    assistantMessage('reply', [textPart('Done.')]),
  ] });
  await act(async () => root.render(createElement(App)));
  await activate('.tool-summary-toggle');
}

async function showChange() {
  await activate('.tool-open-change');
  await act(async () => { await vi.dynamicImportSettled(); });
}

async function shownToolReview() {
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
    return this.matches('button,[data-review-change]') ? new DOMRect(70, 70, 120, 24) : new DOMRect(0, 0, 600, 480);
  });
  review = {
    ...review, source: 'session', ignore_whitespace: false, review_ticket: 'c5133a30-c6d6-4147-89ba-3363cf7652c6',
    files: [review.files[0], { ...review.files[0], path: 'src/b.rs', diff: review.files[0].diff.replaceAll('a.rs', 'b.rs') }],
    totals: { files: 2, additions: 2, deletions: 2, truncated: false },
  };
  const edits = ['a', 'b'].flatMap(key => [
    assistantMessage('request' + key, [toolCallPart(key, 'edit', {
      path: 'src/' + key + '.rs', old_string: 'old', new_string: 'two',
    })]),
    toolMessage('result' + key, [toolResultPart(key, 'edit', 'Edited src/' + key + '.rs (1 replacement)')]),
  ]);
  displayed = snapshot({ workspace_path: '/work/demo', messages: [
    userMessage('user', 'Update two lines'), ...edits, assistantMessage('reply', [textPart('Done.')]),
  ] });
  // Other native commands are not under test. Enable the native bridge
  // before the first guarded review request, after workbench startup.
  await act(async () => root.render(createElement(App)));
  await activate('.tool-summary-toggle');
  await activate('.dock-trigger[aria-label="Open Inspector tab"]');
  vi.stubGlobal('__TAURI_INTERNALS__', { metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } } });
  await showChange();
  expect(container.querySelector('[data-review-change]')?.textContent).toContain('two');
}

const jumpB = '.tool-open-change[aria-label="Show change in src/b.rs"]';
const reviewedFile = '[aria-label="Mark file reviewed"]';

it('keeps hidden, clipped and held-key gestures from replaying a tool jump', async () => {
  await shownToolReview();
  const button = container.querySelector<HTMLElement>(jumpB)!;
  for (const init of [{ key: 'Enter', repeat: true }, { key: ' ', isComposing: true }]) {
    const event = new KeyboardEvent('keydown', { ...init, bubbles: true, cancelable: true });
    await act(async () => { button.dispatchEvent(event); });
    expect(event.defaultPrevented).toBe(true);
  }
  await activate(jumpB, 'click', { detail: 2 });
  button.hidden = true;
  await activate(jumpB);
  button.hidden = false;
  button.getBoundingClientRect = () => new DOMRect(100, -80, 22, 24);
  await activate(jumpB);
  expect(container.querySelector('[data-review-diff]')?.getAttribute('data-review-path')).toBe('src/a.rs');
  expect(reviewCalls()).toHaveLength(1);
});

it('keeps marks across exact A, B, A tool jumps within the same displayed session patch', async () => {
  await shownToolReview();
  await activate(reviewedFile);
  await activate(jumpB);
  expect(container.querySelector('[data-review-diff]')?.getAttribute('data-review-path')).toBe('src/b.rs');
  expect(container.querySelector(reviewedFile)?.getAttribute('aria-description')).toBe('1 of 2 files reviewed');
  await activate(reviewedFile);
  await showChange();
  expect(container.querySelector<HTMLInputElement>(reviewedFile)?.checked).toBe(true);
  expect(container.querySelector(reviewedFile)?.getAttribute('aria-description')).toBe('2 of 2 files reviewed');
  expect(document.activeElement?.getAttribute('data-review-anchor')).toBe('new:2');
  expect(reviewCalls()).toHaveLength(1);
  expect(reads()).toEqual([]);
});

it.each(['same opener', 'Escape'])('returns to the previous Inspector via %s without another read', async how => {
  await shownToolReview();
  await activate(reviewedFile);
  await act(async () => { container.querySelector<HTMLElement>('[data-review-change]')?.focus(); });
  const trigger = container.querySelector<HTMLElement>('.tool-open-change')!;
  if (how === 'Escape') await escapeReview();
  else await showChange();
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)); });
  expect(container.querySelector('#dock-tab-inspector')?.getAttribute('aria-selected')).toBe('true');
  expect(document.activeElement).toBe(trigger);
  expect(reviewCalls()).toHaveLength(1);
  expect(reads()).toEqual([]);
  // Inspector keeps the hidden Review component mounted. A later jump
  // still needs its own display approval and must start with no marks.
  await showChange();
  expect(reviewCalls()).toHaveLength(2);
  expect(container.querySelector<HTMLInputElement>(reviewedFile)?.checked).toBe(false);
  await activate(jumpB);
  await escapeReview();
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)); });
  expect(container.querySelector('#dock-tab-inspector')?.getAttribute('aria-selected')).toBe('true');
  expect(document.activeElement).toBe(container.querySelector(jumpB));
  expect(reviewCalls()).toHaveLength(2);
});

it.each(['watch', 'collapsed', 'filtered', 'different file', 'refresh'])(
  'retires the tool return guard after %s without a hidden navigation', async reason => {
    await shownToolReview();
    if (reason === 'watch') await changeSource('src/b.rs');
    if (reason === 'collapsed') await activate('[data-testid="review-collapse-file"]');
    if (reason === 'filtered') {
      const input = container.querySelector<HTMLInputElement>('[aria-label="Filter changed files"]')!;
      for (const value of ['b.rs', '']) {
        await act(async () => {
          Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, value);
          input.dispatchEvent(new InputEvent('input', { bubbles: true }));
        });
      }
    }
    if (reason === 'different file') {
      await activate('[aria-label="Next changed file"]');
      await activate('[aria-label="Previous changed file"]');
    }
    if (reason === 'refresh') await activate('[aria-label="Refresh changes"]');
    const count = reviewCalls().length;
    await act(async () => { container.querySelector<HTMLElement>('#dock-panel-review')!.focus(); });
    await escapeReview();
    expect(container.querySelector('#dock-tab-inspector')?.getAttribute('aria-selected')).not.toBe('true');
    expect(container.querySelector('[data-review-change]')).toBeNull();
    expect(reviewCalls()).toHaveLength(count);
    expect(reads()).toEqual([]);
  },
);

it.each(['watched', 'partial', 'missing line', 'unmatched', 'clipped', 'ambiguous'])(
  'requests a fresh display when stepping through tool changes with a %s patch', async kind => {
    const load = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (cmd, args) => {
      const result = await load(cmd, args);
      if (cmd !== 'review_changes' || reviewCalls().length !== 1) return result;
      const initial = structuredClone(review);
      if (kind === 'partial') initial.totals.truncated = true;
      if (kind === 'clipped') initial.files[1].truncated = true;
      if (kind === 'missing line') initial.files[1].diff = initial.files[1].diff.replace('+two', '+changed');
      if (kind === 'unmatched') initial.files.pop();
      if (kind === 'ambiguous') initial.files.push(initial.files[1]);
      initial.totals.files = initial.files.length;
      return initial;
    });
    await shownToolReview();
    if (kind === 'watched') await changeSource('src/b.rs');
    await activate(jumpB);
    expect(reviewCalls()).toHaveLength(2);
    expect(container.querySelector('[data-review-diff]')?.getAttribute('data-review-path')).toBe('src/b.rs');
    expect(reads()).toEqual([]);
  },
);

function reviewCalls() {
  return bridge.invoke.mock.calls.filter(([cmd]) => cmd === 'review_changes');
}

function delayReview() {
  let finish!: (value: SessionReview) => void;
  pendingReview = new Promise<SessionReview>((resolve) => { finish = resolve; });
  return async (result = review) => {
    pendingReview = null;
    await act(async () => finish(result));
  };
}

async function escapeReview() {
  await act(async () => {
    document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'Escape', bubbles: true, cancelable: true,
    }));
  });
  await act(async () => { await new Promise((resolve) => setTimeout(resolve, 1)); });
}

function typeDraft(input: HTMLTextAreaElement, value: string) {
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(input, value);
    input.dispatchEvent(new InputEvent('input', { bubbles: true }));
  });
}

it.each(['unified', 'split'])('reveals a completed edit in %s review and restores focus on Escape', async (layout) => {
  localStorage.setItem(REVIEW_LAYOUT_KEY, layout);
  const width = vi.spyOn(Element.prototype, 'clientWidth', 'get').mockImplementation(function (this: Element) {
    return this.hasAttribute('data-review-diff') ? 780 : 0;
  });
  try {
    // A different file sorts first, with exactly the same hunk contents.
    review.files.unshift({ ...review.files[0], path: 'first.rs',
      diff: review.files[0].diff.replaceAll('src/a.rs', 'first.rs') });
    review.totals.files++;
    await mountEdit();
    const input = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
    typeDraft(input, 'keep the prompt');
    expect(reviewCalls()).toHaveLength(0);
    const trigger = container.querySelector<HTMLButtonElement>('.tool-open-change')!;
    expect(trigger.getAttribute('aria-label')).toBe('Show change in src/a.rs');
    expect(container.querySelector('.tool-step-main')?.getAttribute('title')).toContain('inspector');
    expect(container.querySelector('.tool-open-file')).not.toBeNull();
    await showChange();
    expect(reviewCalls()).toEqual([['review_changes', {
      source: 'session', base: null, sessionId: SESSION_ID, ignoreWhitespace: false,
    }]]);
    expect(container.querySelector('[data-review-diff]')?.getAttribute('data-review-path')).toBe('src/a.rs');
    expect(container.querySelector('[data-review-layout]')?.getAttribute('data-review-layout')).toBe(layout);
    const marker = container.querySelector('[data-review-change]');
    expect(marker?.getAttribute('data-review-anchor')).toBe('new:2');
    expect(marker?.querySelector('.diff-text')?.textContent).toBe('two');
    expect(document.activeElement).toBe(marker);
    expect(window.getSelection()?.toString()).toBe('');
    expect(input.value).toBe('keep the prompt');
    expect(bridge.read).not.toHaveBeenCalled();
    await escapeReview();
    expect(document.activeElement).toBe(trigger);
    expect(container.querySelector('[data-review-change]')).toBeNull();
    expect(input.value).toBe('keep the prompt');
    await activate('.tool-open-file');
    expect(reads()).toEqual([['read_workspace_file', { path: 'src/a.rs', expectedWorkspace: '/work/demo' }]]);
    expect(bridge.read).toHaveBeenCalledExactlyOnceWith('src/a.rs');
  } finally {
    width.mockRestore();
  }
});

it('returns to the Session source, reopens a collapsed diff and consumes the jump once', async () => {
  await mountEdit();
  await openReview();
  await activate('[data-review-source="uncommitted"]');
  expect(reviewCalls().at(-1)?.[1].source).toBe('uncommitted');
  await showChange();
  expect(reviewCalls().map(([, args]) => args.source)).toEqual(['session', 'uncommitted', 'session']);
  expect(container.querySelector('[data-review-change]')).not.toBeNull();
  await activate('[data-testid="review-collapse-file"]');
  expect(container.querySelector('[data-review-change]')).toBeNull();
  await showChange();
  expect(container.querySelector('[data-review-collapsed="false"]')).not.toBeNull();
  expect(container.querySelector('[data-review-change]')).not.toBeNull();
  await activate('button[aria-label="Refresh changes"]');
  expect(container.querySelector('[data-review-change]')).toBeNull();
  expect(container.querySelector('[data-review-anchor="new:2"]')).not.toBeNull();
});

it('preserves unsaved review comments and pending delete confirmations without reloading', async () => {
  await mountEdit();
  await openReview();
  await activate('[data-review-comment-button="new:2"]');
  const draft = container.querySelector<HTMLTextAreaElement>('[data-review-comment-input]')!;
  typeDraft(draft, 'keep the comment');
  await showChange();
  expect(reviewCalls()).toHaveLength(1);
  expect(container.querySelector('[data-review-comment-input]')).toBe(draft);
  expect(draft.value).toBe('keep the comment');
  await activate('[data-review-comment-action="save-comment"]');
  await activate('[data-review-comment-action="delete"]');
  await showChange();
  expect(reviewCalls()).toHaveLength(1);
  expect(container.querySelector('[data-review-comment-confirm]')).not.toBeNull();
  await activate('[data-review-comment-action="cancel-delete"]');
  await showChange();
  expect(reviewCalls()).toHaveLength(2);
  expect(container.querySelector('[data-review-comment-id]')?.textContent).toContain('keep the comment');
  expect(container.querySelector('[data-review-change]')).not.toBeNull();
});

it('reports unmatched or stale results without picking the first file', async () => {
  await mountEdit();
  review.files[0].truncated = true;
  await showChange();
  expect(container.querySelector('.review-no-file')?.textContent).toContain('current session diff');
  expect(container.querySelector('[data-review-anchor]')).toBeNull();
  review.files = [];
  await showChange();
  expect(container.querySelector('.review-empty')?.textContent).toContain('current session diff');
  review.session_id = SESSION_ID_2;
  await showChange();
  expect(container.querySelector('.review-state-error')?.textContent).toContain('different review');
  expect(container.querySelector('[data-review-change]')).toBeNull();
  expect(bridge.read).not.toHaveBeenCalled();
});

it('does not resurrect a delayed change after Escape or a deliberate source switch', async () => {
  await mountEdit();
  let finish = delayReview();
  await showChange();
  expect(document.activeElement).toBe(container.querySelector('#dock-panel-review'));
  await escapeReview();
  await finish();
  expect(document.activeElement).toBe(container.querySelector('.tool-open-change'));
  expect(container.querySelector('[data-review-change]')).toBeNull();

  finish = delayReview();
  await showChange();
  pendingReview = null;
  await activate('[data-review-source="uncommitted"]');
  await finish();
  expect(container.querySelector('[data-review-source-current]')?.getAttribute('data-review-source-current'))
    .toBe('uncommitted');
  expect(container.querySelector('[data-review-change]')).toBeNull();
});

it('does not steal focus back when a delayed change finishes while typing a draft', async () => {
  await mountEdit();
  const finish = delayReview();
  await showChange();
  const input = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
  act(() => input.focus());
  typeDraft(input, 'keep typing');
  await finish();
  expect(document.activeElement).toBe(input);
  expect(input.value).toBe('keep typing');
  expect(container.querySelector('[data-review-change]')).not.toBeNull();
});

it('discards a delayed change after the active session and workspace switch', async () => {
  await mountEdit();
  const finish = delayReview();
  await showChange();
  const next = session({ id: SESSION_ID_2 });
  displayed = snapshot({ workspace_path: '/work/next', session: next, sessions: [next] });
  await act(async () => bridge.agent?.({
    payload: { type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 },
  }));
  await finish();
  expect(container.querySelector('.tool-open-change')).toBeNull();
  expect(container.querySelector('[data-review-change]')).toBeNull();
  expect(bridge.read).not.toHaveBeenCalled();
});

const deleted = '--- a/old.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-removed\n';
const added = '--- /dev/null\n+++ b/new.rs\n@@ -0,0 +1 @@\n+created\n';

function patchKey(key: string) {
  act(() => {
    document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', {
      key, bubbles: true, cancelable: true,
    }));
  });
}

async function mountLivePatch() {
  displayed = snapshot({
    workspace_path: '/work/demo', busy: true, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID],
    messages: [userMessage('user', 'Apply a patch')],
  });
  review.files.push(
    { ...review.files[0], path: 'old.rs', status: 'deleted', additions: 0, diff: deleted },
    { ...review.files[0], path: 'new.rs', status: 'added', deletions: 0, diff: added },
  );
  review.totals = { files: 3, additions: 2, deletions: 2, truncated: false };
  await act(async () => root.render(createElement(App)));
  const call = { session_id: SESSION_ID, message_id: 'assistant', call_id: 'patch', name: 'apply_patch' };
  await act(async () => bridge.agent?.({
    payload: { ...call, type: 'tool_call_started', arguments: { patch: '../untrusted' } },
  }));
  await activate('.tool-summary-toggle');
  expect(container.querySelector('.tool-patch')).toBeNull();
  await act(async () => bridge.agent?.({
    payload: { ...call, type: 'tool_call_completed', output: 'Applied patch to 3 files',
      is_error: false, truncated: false, diff: deleted + '\n' + review.files[0].diff + '\n' + added },
  }));
}

it('opens exactly the chosen patch hunk and returns to its control before closing the list', async () => {
  await mountLivePatch();
  expect(container.querySelector('.tool-step-row .tool-open-file')).toBeNull();
  expect(container.querySelector('.tool-step-row .tool-open-change')).toBeNull();
  const toggle = container.querySelector<HTMLButtonElement>('.tool-patch-toggle')!;
  expect(toggle.textContent).toBe('3 changed files');
  toggle.focus();
  patchKey('ArrowUp');
  const rows = container.querySelectorAll('.tool-patch-list li');
  expect(rows).toHaveLength(3);
  expect(rows[0].querySelector('.tool-open-file')).toBeNull();
  expect(document.activeElement).toBe(rows[2].querySelector('.tool-open-change'));
  patchKey('Home');
  expect(document.activeElement).toBe(rows[0].querySelector('.tool-open-change'));
  patchKey('ArrowDown');
  expect(document.activeElement).toBe(rows[1].querySelector('.tool-open-change'));
  expect(reviewCalls()).toHaveLength(0);
  expect(bridge.read).not.toHaveBeenCalled();
  await activate('.tool-patch-list li:nth-child(2) .tool-open-change');
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(reviewCalls()).toHaveLength(1);
  expect(container.querySelector('[data-review-diff]')?.getAttribute('data-review-path')).toBe('src/a.rs');
  expect(document.activeElement?.getAttribute('data-review-anchor')).toBe('new:2');
  await escapeReview();
  expect(document.activeElement).toBe(rows[1].querySelector('.tool-open-change'));
  patchKey('Escape');
  expect(document.activeElement).toBe(toggle);
  expect(toggle.getAttribute('aria-expanded')).toBe('false');
  expect(container.querySelector('.tool-patch-list')).toBeNull();
  expect(bridge.read).not.toHaveBeenCalled();
  expect(container.querySelector('.tool-view-diff')).not.toBeNull();
  expect(container.querySelector('.tool-step-main')?.getAttribute('title')).toContain('inspector');
});

it('distinguishes deleted old lines from live per-file source actions', async () => {
  await mountLivePatch();
  await activate('.tool-patch-toggle');
  await activate('.tool-patch-list li:first-child .tool-open-change');
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(document.activeElement?.getAttribute('data-review-anchor')).toBe('old:1');
  expect(container.querySelector('.review-open-file')).toBeNull();
  await escapeReview();
  await activate('.tool-patch-list li:last-child .tool-open-file');
  expect(reads()).toEqual([['read_workspace_file', { path: 'new.rs', expectedWorkspace: '/work/demo' }]]);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith('new.rs');
  expect(container.querySelector('.file-viewer-line[data-jump]')?.textContent).toContain('one');
});

it('shows restored patch hints only through the matching session review', async () => {
  const patch = [
    '*** Begin Patch', '*** Update File: src/a.rs', '@@', ' one', '-old', '+two',
    '*** Add File: new.rs', '+created', '*** End Patch',
  ].join('\n');
  displayed = snapshot({ workspace_path: '/work/demo', messages: [
    userMessage('user', 'Apply a patch'),
    assistantMessage('request', [toolCallPart('call', 'apply_patch', { patch })]),
    toolMessage('result', [toolResultPart('call', 'apply_patch', 'Applied patch to 2 files')]),
    assistantMessage('reply', [textPart('Done.')]),
  ] });
  await act(async () => root.render(createElement(App)));
  await activate('.tool-summary-toggle');
  await activate('.tool-patch-toggle');
  expect(container.querySelector('.tool-open-file')).toBeNull();
  await activate('.tool-patch-list li:last-child .tool-open-change');
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(container.querySelector('.review-no-file')?.textContent).toContain('current session diff');
  expect(container.querySelector('[data-review-change]')).toBeNull();
  await escapeReview();
  await activate('.tool-patch-list li:first-child .tool-open-change');
  expect(document.activeElement?.getAttribute('data-review-anchor')).toBe('new:2');
  expect(bridge.read).not.toHaveBeenCalled();
});

it('bounds keyboard stops in long lists and discards open choices across owners', async () => {
  const open = vi.fn();
  const diff = Array.from({ length: 200 }, (_, i) => added.replace('new.rs', 'path-' + i + '.rs')).join('');
  const tool: ToolStepView = {
    callId: 'same-call', messageId: 'same-message', name: 'apply_patch', arguments: {}, argumentsText: '{}',
    status: 'completed', progress: '', output: 'Applied patch to 200 files', isError: false, truncated: false,
    images: [], diff, durationMs: null, startedAt: null, finishedAt: null, seq: 1,
  };
  const show = (sessionId: string | null, workspace = '/work/demo') => act(() => {
    root.render(createElement(ToolTimeline, {
      tools: [tool], selectedCallId: null, onSelectTool: vi.fn(), navigation: { workspace, sessionId, open },
    }));
  });
  let resize: (() => void) | null = null;
  vi.stubGlobal('ResizeObserver', class {
    constructor(readonly callback: () => void) {}
    observe() { resize = this.callback; }
    disconnect() { resize = null; }
  });
  const resized = () => resize?.();
  show(null);
  await activate('.tool-summary-toggle');
  expect(container.querySelector('.tool-patch')).toBeNull();
  show(SESSION_ID);
  container.querySelector<HTMLButtonElement>('.tool-patch-toggle')!.focus();
  patchKey('ArrowDown');
  const first = container.querySelector<HTMLButtonElement>('.tool-open-change')!;
  first.scrollIntoView = vi.fn();
  resized();
  expect(first.scrollIntoView).toHaveBeenCalledExactlyOnceWith({ block: 'nearest', inline: 'nearest' });
  expect(resize).toBeNull();
  expect(container.querySelectorAll('.tool-patch-list li')).toHaveLength(200);
  expect(container.querySelectorAll('.tool-patch-list button[tabindex="0"]')).toHaveLength(2);
  act(() => container.querySelector<HTMLButtonElement>('.tool-patch-list .tool-open-file')!.focus());
  patchKey('End');
  expect(document.activeElement?.getAttribute('aria-label')).toBe('Open path-199.rs at line 1');
  const stale = container.querySelector<HTMLButtonElement>('.tool-open-change')!;
  show(SESSION_ID_2);
  expect(container.querySelector('.tool-patch-list')).toBeNull();
  expect(stale.isConnected).toBe(false);
  stale.click();
  container.querySelector<HTMLButtonElement>('.tool-patch-toggle')!.focus();
  patchKey('ArrowDown');
  const next = container.querySelector<HTMLButtonElement>('.tool-open-change')!;
  next.scrollIntoView = vi.fn();
  act(() => container.querySelector<HTMLButtonElement>('.tool-step-main')!.focus());
  resized();
  expect(next.scrollIntoView).not.toHaveBeenCalled();
  show(SESSION_ID_2, '/work/other');
  expect(container.querySelector('.tool-patch-list')).toBeNull();
  expect(open).not.toHaveBeenCalled();
});

const liveCall = { session_id: SESSION_ID, message_id: 'message', call_id: 'edit', name: 'edit' };
const liveSource = '.tool-view-file';
const disclosure = '.tool-summary-toggle';
const reads = () => bridge.invoke.mock.calls.filter(([name]) => name === 'read_workspace_file');
async function completeTimelineDiff(diff: string, truncated = false, call = liveCall) {
  await act(async () => bridge.agent?.({
    payload: { ...call, type: 'tool_call_completed', output: 'Finished.', is_error: false, truncated, diff },
  }));
}
async function mountTimelineDiff(diff: string, truncated = false) {
  displayed = snapshot({
    workspace_path: '/work/demo', busy: true, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID],
    messages: [userMessage('user', 'Update a line')],
  });
  await act(async () => root.render(createElement(App)));
  await act(async () => bridge.agent?.({
    payload: { ...liveCall, type: 'tool_call_started', arguments: { path: 'wrong.rs' } },
  }));
  expect(container.querySelector(liveSource)).toBeNull();
  await completeTimelineDiff(diff, truncated);
}

it('shows an independent View file action for a collapsed live diff and keeps its exact project and focus', async () => {
  const diff = review.files[0].diff.replaceAll('src/a.rs', '/work/demo/src/a.rs');
  await mountTimelineDiff(diff);
  const toggle = container.querySelector(disclosure)!;
  const source = container.querySelector<HTMLButtonElement>(liveSource)!;
  expect(toggle.getAttribute('aria-expanded')).toBe('false');
  expect(source.getAttribute('aria-label')).toBe('View file src/a.rs');
  expect(source.title).toBe('Open src/a.rs at line 2');
  expect(toggle.contains(source)).toBe(false);
  expect(container.querySelector('.tool-view-diff')?.contains(source)).toBe(false);
  expect(reads()).toEqual([]);
  const draft = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
  typeDraft(draft, 'preserve my draft');
  await activate(liveSource);
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(reads()).toEqual([['read_workspace_file', { path: 'src/a.rs', expectedWorkspace: '/work/demo' }]]);
  expect(container.querySelector('.file-viewer-line[data-jump]')?.textContent).toContain('two');
  expect(container.querySelector('#dock-panel-inspector:not([hidden])')).toBeNull();
  expect(container.querySelector('#dock-panel-inspector')?.hasAttribute('inert')).toBe(true);
  expect(container.querySelector('#dock-panel-inspector .inspector-tool')).toBeNull();
  expect(reviewCalls()).toEqual([]);
  await activate('button[aria-label="Close file viewer"]');
  await act(async () => { await new Promise<void>((done) => requestAnimationFrame(() => done())); });
  expect(document.activeElement).toBe(source);
  expect(draft.value).toBe('preserve my draft');
  expect(toggle.getAttribute('aria-expanded')).toBe('false');
  await activate(disclosure);
  expect(container.querySelector(liveSource)).toBeNull();
  await activate('.tool-open-file');
  expect(reads()).toEqual(Array(2).fill(['read_workspace_file', { path: 'src/a.rs', expectedWorkspace: '/work/demo' }]));
  expect(toggle.getAttribute('aria-expanded')).toBe('true');
});

it.each(['outside', 'deleted', 'truncated', 'ambiguous', 'malformed'])(
  'keeps the saved %s diff inspectable without reading the current file or a tool argument',
  async (reason) => {
    const valid = review.files[0].diff;
    const diff = reason === 'outside' ? valid.replaceAll('src/a.rs', '/work/demolition/src/a.rs')
      : reason === 'deleted' ? deleted : reason === 'ambiguous' ? valid + valid
        : reason === 'malformed' ? valid + 'extra' : valid;
    await mountTimelineDiff(diff, reason === 'truncated');
    expect(container.querySelector(liveSource)).toBeNull();
    expect(container.querySelector('.tool-view-diff')?.getAttribute('aria-description')).toContain('unavailable');
    await activate('.tool-view-diff');
    await act(async () => { await vi.dynamicImportSettled(); });
    expect(container.querySelector('.inspector-panel .diff-line')?.textContent).toContain(reason === 'deleted' ? 'removed' : 'one');
    expect(container.querySelector(disclosure)?.getAttribute('aria-expanded')).toBe('false');
    await activate(disclosure);
    expect(container.querySelector('.tool-open-file')).toBeNull();
    expect(reads()).toEqual([]);
    expect(bridge.external).not.toHaveBeenCalled();
    expect(reviewCalls()).toEqual([]);
  },
);

it('never substitutes another file for the latest diff and rejects ambiguous call IDs', async () => {
  const valid = review.files[0].diff;
  await mountTimelineDiff(valid);
  expect(container.querySelector(liveSource)).not.toBeNull();
  await completeTimelineDiff(deleted, false, { ...liveCall, call_id: 'newer' });
  expect(container.querySelector(liveSource)).toBeNull();
  await completeTimelineDiff(valid, false, { ...liveCall, message_id: 'replacement' });
  expect(container.querySelector(liveSource)).toBeNull();
  await activate(disclosure);
  expect(container.querySelector('.tool-open-file')).toBeNull();
  expect(reads()).toEqual([]);
});

it.each(['wrong file', 'binary', 'media', 'read failure', 'changed call', 'focus moved', 'new chat'])(
  'drops a pending timeline file on %s without a new tab or fallback read',
  async (reason) => {
    let finish!: (file: WorkspaceFileContent) => void;
    let reject!: (error: unknown) => void;
    bridge.read.mockImplementationOnce(() => new Promise((resolve, fail) => { finish = resolve; reject = fail; }));
    await mountTimelineDiff(review.files[0].diff);
    const before = localStorage.getItem(FILE_TABS_KEY);
    await activate(liveSource);
    expect(reads()).toEqual([['read_workspace_file', { path: 'src/a.rs', expectedWorkspace: '/work/demo' }]]);
    if (reason === 'changed call') await completeTimelineDiff(review.files[0].diff.replaceAll('a.rs', 'b.rs'));
    if (reason === 'focus moved') container.querySelector<HTMLButtonElement>(disclosure)!.focus();
    if (reason === 'new chat') {
      const next = session({ id: SESSION_ID_2 });
      displayed = snapshot({ workspace_path: '/work/demo', session: next, sessions: [next] });
      await act(async () => bridge.agent?.({
        payload: { type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 },
      }));
    }
    await act(async () => {
      if (reason === 'read failure') reject(new Error('/secret/private-path'));
      else finish({
        ...source(reason === 'wrong file' ? 'other.rs' : 'src/a.rs'),
        binary: reason === 'binary', extension: reason === 'media' ? 'png' : 'rs',
      });
      await vi.dynamicImportSettled();
    });
    expect(container.querySelector('.file-viewer-layer')).toBeNull();
    expect(container.textContent).not.toContain('/secret/private-path');
    expect(reads()).toHaveLength(1);
    expect(bridge.invoke.mock.calls.filter(([command]) => /^read_workspace_(image|media|pdf)/.test(command))).toEqual([]);
    expect(bridge.external).not.toHaveBeenCalled();
    expect(localStorage.getItem(FILE_TABS_KEY)).toBe(before);
    if (reason === 'focus moved') expect(document.activeElement).toBe(container.querySelector(disclosure));
  },
);

const searchFile = '.file-viewer-message.is-error button:nth-of-type(2)';
const inlineCode = 'code[data-inline-file]';

function failedReference(probe = async (path: string): Promise<unknown> => ({ path, exists: false, size: 0, mtime_ms: 0 })) {
  const handler = bridge.invoke.getMockImplementation()!;
  const search = vi.fn(async () => ['a', 'b'].map((dir) => ({dir, name: 'main.rs', path: dir + '/main.rs'})));
  bridge.invoke.mockImplementation((name, args) => {
    if (name === 'workspace_file_stat' && args?.missingReference) return probe(args.path);
    if (name === 'search_workspace_files') return search();
    return handler(name, args);
  });
  bridge.read.mockRejectedValueOnce(new Error('File unavailable'));
  return search;
}

it.each([
  [String.fromCharCode(96) + 'main.rs:2:1' + String.fromCharCode(96), inlineCode],
  ['[source](main.rs#L2C1)', link],
])('offers a scoped search after an absent file without reading either result until chosen: %s', async (body, selector) => {
  const search = failedReference();
  await mount(body);
  expect(bridge.read).not.toHaveBeenCalled();
  await activate(selector);
  expect(bridge.invoke).toHaveBeenCalledWith('workspace_file_stat', {
    path: 'main.rs', expectedWorkspace: '/work/demo', missingReference: true,
  });
  expect(search).not.toHaveBeenCalled();
  expect(container.querySelector(searchFile)?.textContent).toContain('Search workspace files');
  await activate(searchFile);
  await act(async () => { await vi.dynamicImportSettled(); });
  const input = container.querySelector<HTMLInputElement>('.quick-open-input')!;
  expect(input).toBe(document.activeElement);
  expect(input.value).toBe('main.rs:2:1');
  await act(async () => { await new Promise((resolve) => setTimeout(resolve, 160)); });
  expect(search).toHaveBeenCalledTimes(1);
  expect(bridge.invoke).toHaveBeenCalledWith('search_workspace_files',expect.objectContaining({
    query: 'main.rs', expectedWorkspace: '/work/demo',
  }));
  expect(container.querySelectorAll('.quick-open-row')).toHaveLength(2);
  expect(bridge.read).toHaveBeenCalledTimes(1);
  await pickerKey('ArrowDown', {ctrlKey:false});
  await pickerKey('Enter', {ctrlKey:false});
  expect(bridge.read.mock.calls.map(([path]) => path)).toEqual(['main.rs','b/main.rs']);
  expect(container.querySelector('.file-viewer-line[data-jump]')?.textContent).toContain('two');
  expect(container.querySelector('.quick-open-input')).toBeNull();
  await pickerKey('p');
  expect(container.querySelector<HTMLInputElement>('.quick-open-input')?.value).toBe('');
});

it.each(['picker', 'palette', 'switcher'])(
  'offers a moved file search in the %s only after confirmed absence and a fresh choice', async mode => {
    const field = await fileSearchDraft();
    await pickerKey(mode === 'picker' ? 'p' : mode === 'palette' ? 'k' : 'o');
    const probe = vi.fn(async (path: string) => ({ path, exists: false, size: 0, mtime_ms: 0 }));
    failedReference(probe);
    const path = 'src/atlas22.rs';
    let paths = [path];
    const { searches, filterTurn } = watchFilterSearch(() => paths);
    const input = container.querySelector<HTMLInputElement>('.palette-search-input')!;
    await filterTurn(() => localInput(input, 'atlas:2:3'));
    await activate(mode === 'picker' ? '.quick-open-row' : '.palette-file-row');
    expect(bridge.read).toHaveBeenCalledExactlyOnceWith(path);
    expect(probe).toHaveBeenCalledExactlyOnceWith(path);
    expect(bridge.invoke).toHaveBeenCalledWith('workspace_file_stat', {
      path, expectedWorkspace: '/work/demo', missingReference: true,
    });
    expect(searches).toEqual(['atlas']);
    paths = ['lib/atlas22.rs', 'archive/atlas22-renamed.rs'];
    await filterTurn(() => activate(searchFile));
    const picker = container.querySelector<HTMLInputElement>('.quick-open-input')!;
    expect(document.activeElement).toBe(picker);
    expect(picker.value).toBe('atlas22');
    expect(searches).toEqual(['atlas', 'atlas22']);
    expect(bridge.read).toHaveBeenCalledOnce();
    await localKey(picker, 'Escape');
    await act(async () => { await new Promise<void>(resolve => requestAnimationFrame(() => resolve())); });
    expect(document.activeElement).toBe(container.querySelector(searchFile));
    expect(bridge.read).toHaveBeenCalledOnce();
    await filterTurn(() => activate(searchFile));
    await activate('[data-path="archive/atlas22-renamed.rs"]');
    expect(bridge.read.mock.calls).toEqual([[path], ['archive/atlas22-renamed.rs']]);
    expect(container.querySelector('.file-viewer-code')).not.toBeNull();
    expect(container.querySelector('[data-source-column], [data-jump], .quick-open-input')).toBeNull();
    await activate('.file-viewer-close');
    await act(async () => { await new Promise<void>(resolve => requestAnimationFrame(() => resolve())); });
    expect(document.activeElement).toBe(field);
    expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([1, 9, 'backward']);
    expect(field.value).toBe('Keep the draft');
  },
);

it.each(['pending', 'confirmed', 'denied'])(
  'requires a new absence check after Retry without carrying a link location (%s)', async mode => {
    let release: (() => void) | undefined;
    let probes = 0;
    const search = failedReference(async path => {
      probes++;
      if (probes === 1 && mode === 'pending') await new Promise<void>(resolve => { release = resolve; });
      if (probes === 2 && mode === 'denied') throw new Error('Access denied');
      return { path, exists: false, size: 0, mtime_ms: 0 };
    });
    bridge.read.mockRejectedValueOnce(new Error('Still unavailable'));
    await mount('[Source](src/main.rs:2:3)');
    await activate(link);
    expect(!!container.querySelector(searchFile)).toBe(mode !== 'pending');
    await activate('.file-viewer-message.is-error button');
    expect(probes).toBe(2);
    if (release) await act(async () => release?.());
    expect(bridge.read.mock.calls).toEqual([['src/main.rs'], ['src/main.rs']]);
    expect(search).not.toHaveBeenCalled();
    if (mode === 'denied') {
      expect(container.querySelector(searchFile)).toBeNull();
    } else {
      await activate(searchFile);
      await act(async () => { await vi.dynamicImportSettled(); });
      expect(container.querySelector<HTMLInputElement>('.quick-open-input')?.value).toBe('main');
      await pickerKey('Escape', { ctrlKey: false });
    }
    await activate('.file-viewer-message.is-error button');
    expect(container.querySelector('.file-viewer-code')).not.toBeNull();
    expect(container.querySelector('[data-source-column], [data-jump], .file-viewer-message.is-error')).toBeNull();
    expect(bridge.read).toHaveBeenCalledTimes(3);
  },
);

it.each(['absent', 'late', 'changed', 'unrelated', 'other', 'close'])(
  'ties a saved tab recovery to the active unchanged failed read (%s)', async mode => {
    await linkedSourceTabs();
    let release: (() => void) | undefined;
    const delayed = ['late', 'other', 'close'].includes(mode);
    const search = failedReference(async path => {
      if (delayed) await new Promise<void>(resolve => { release = resolve; });
      return { path, exists: false, size: 0, mtime_ms: 0 };
    });
    await activate(sourceTabB);
    expect(!!container.querySelector(searchFile)).toBe(!delayed);
    if (mode === 'other') await activate(sourceTabA);
    if (mode === 'close') await activate('.file-viewer-close');
    if (mode === 'late' || mode === 'changed') await changeSource('src/b.rs');
    if (mode === 'unrelated') await changeSource('src/unrelated.rs');
    if (release) await act(async () => release?.());
    expect(!!container.querySelector(searchFile)).toBe(mode === 'absent' || mode === 'unrelated');
    expect(search).not.toHaveBeenCalled();
    if (mode === 'absent') {
      await activate(searchFile);
      await act(async () => { await vi.dynamicImportSettled(); });
      expect(container.querySelector<HTMLInputElement>('.quick-open-input')?.value).toBe('b');
    }
    expect(bridge.read).toHaveBeenCalledTimes(mode === 'other' ? 4 : 3);
  },
);

it('drops late absence replies after a successful retry of the same path', async () => {
  let complete!: () => void;
  const search = failedReference(async (path) => {
    await new Promise<void>((resolve) => { complete = resolve; });
    return { path, exists: false, size: 0, mtime_ms: 0 };
  });
  await mount('[source](main.rs)');
  await activate(link);
  await activate('.file-viewer-message.is-error button');
  await act(async () => complete());
  expect(container.querySelector(searchFile)).toBeNull();
  expect(container.querySelector('.file-viewer-message.is-error')).toBeNull();
  expect(bridge.read).toHaveBeenCalledTimes(2);
  expect(search).not.toHaveBeenCalled();
});

it.each(['[source](/work/demo/main.rs)', '[source](auth.json)', '[source](.config/main.rs)', '[source](notes.md#idea)'])(
  'never offers search or requests an absence check for %s', async (body) => {
    const probe = vi.fn();
    const search = failedReference(probe);
    await mount(body);
    await activate(link);
    expect(probe).not.toHaveBeenCalled();
    expect(container.querySelector(searchFile)).toBeNull();
    expect(search).not.toHaveBeenCalled();
  },
);

it.each([undefined, {path:'different', exists:false, size:0, mtime_ms:0}, {path:'main.rs',exists:true,size:0,mtime_ms:0}])(
  'preserves the read error and Retry when a probe fails or disagrees: %o', async (reply) => {
    const search = failedReference(async () => { if (!reply) throw new Error('access denied'); return reply; });
    await mount('[source](main.rs)');
    await activate(link);
    expect(container.querySelector('.file-viewer-message.is-error')?.textContent).toContain('File unavailable');
    expect(container.querySelector(searchFile)).toBeNull();
    expect(search).not.toHaveBeenCalled();
    await activate('.file-viewer-message.is-error button');
    expect(bridge.read).toHaveBeenCalledTimes(2);
  },
);

it('toggles Quick Open over a suspended viewer without activating or closing its underlying file', async () => {
  const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  try {
    const saved = await mountFileHistory();
    await pickerKey('Tab');
    await activate('[data-path="src/first.rs"]');
    const selector = '[aria-label="Open another file"]';
    const button = container.querySelector<HTMLButtonElement>(selector)!;
    const code = container.querySelector('.file-viewer-code');
    expect(code).not.toBeNull();
    await act(async () => button.focus());
    await activate(selector, 'click', { detail: 1 });
    const query = container.querySelector<HTMLInputElement>('.quick-open-input')!;
    expect(document.activeElement).toBe(query);
    const mod = { ctrlKey: true, code: 'KeyP' };
    expect(await localKey(query, 'p', { ...mod, repeat: true })).toBe(true);
    expect(query.isConnected).toBe(true);
    expect(await localKey(query, 'p', mod)).toBe(true);
    await act(async () => { await new Promise<void>(resolve => requestAnimationFrame(() => resolve())); });
    expect(query.isConnected).toBe(false);
    expect(document.activeElement).toBe(button);
    expect(container.querySelector('.file-viewer-code')).toBe(code);
    expect(bridge.read).toHaveBeenCalledExactlyOnceWith(saved.active);
  } finally { focus.mockRestore(); }
});

it('returns the same backward draft to its editor after Quick Open sequence or rebound shortcut dismissal', async () => {
  const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  try {
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ keymapOverrides: {
      quickOpen: ['F2 F3', 'F8'], commandPalette: ['F2 F4'],
    } }));
    await mount('Files');
    const field = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
    await act(async () => {
      field.focus();
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, 'Keep the draft');
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
    field.setSelectionRange(1, 9, 'backward');
    const picker = () => container.querySelector<HTMLInputElement>('.quick-open-input');
    for (const route of [['F2', 'F3'], ['F8']]) {
      for (const stroke of route) expect(await localKey(field, stroke)).toBe(true);
      const query = picker()!;
      expect(document.activeElement).toBe(query);
      await localKey(query, 'p', { ctrlKey: true, code: 'KeyP' });
      await localKey(query, 'F2');
      expect(container.querySelector('.shortcut-sequence-hint')?.textContent).not.toContain('F4');
      await localKey(query, 'F4');
      expect(document.activeElement).toBe(query);
      for (const stroke of route) expect(await localKey(query, stroke)).toBe(true);
      await act(async () => { await new Promise<void>(resolve => requestAnimationFrame(() => resolve())); });
      expect(document.activeElement).toBe(field);
      expect(picker()).toBeNull();
      await localKey(field, route.at(-1)!, { repeat: true });
      expect(picker()).toBeNull();
      expect([field.value, field.selectionStart, field.selectionEnd, field.selectionDirection])
        .toEqual(['Keep the draft', 1, 9, 'backward']);
    }
    expect(bridge.read).not.toHaveBeenCalled();
    expect(bridge.invoke.mock.calls.some(([name]) => name === 'send_prompt')).toBe(false);
  } finally { focus.mockRestore(); }
});

it.each(['escape', 'add', 'close'])('retains a backward source range through pure viewer moves before %s', async action => {
  const saved = await mountFileHistory();
  await pickerKey('Tab');
  await activate('[data-path="src/first.rs"]');
  const code = container.querySelector<HTMLElement>('.file-viewer-code')!;
  const endpoint = (n: number) => document.createTreeWalker(
    code.querySelector('[data-line="' + n + '"] .file-viewer-text')!, NodeFilter.SHOW_TEXT,
  ).nextNode()!;
  const first = endpoint(1), last = endpoint(3);
  const selection = document.getSelection()!;
  const second = container.querySelector<HTMLButtonElement>('.file-tab-label[aria-label="2"]')!;
  const strip = second.closest<HTMLElement>('.file-tabs')!;
  const previous = Object.getOwnPropertyDescriptor(document, 'elementFromPoint');
  Object.defineProperty(document, 'elementFromPoint', { configurable: true, value: () => strip });
  onTestFinished(() => {
    if (previous) Object.defineProperty(document, 'elementFromPoint', previous);
    else Reflect.deleteProperty(document, 'elementFromPoint');
  });
  strip.getBoundingClientRect = () => new DOMRect(0, 0, 700, 36);
  for (const cell of strip.querySelectorAll<HTMLElement>('.file-tab')) {
    cell.getBoundingClientRect = () => new DOMRect([...strip.children].indexOf(cell) * 100, 0, 100, 36);
  }
  async function pointer(type: string, x: number) {
    const event = new MouseEvent(type, {
      clientX: x, clientY: 16, buttons: type === 'pointerup' ? 0 : 1, cancelable: true, bubbles: true,
    });
    Object.assign(event, { pointerId: 1, pointerType: 'mouse', isPrimary: true });
    await act(async () => { second.dispatchEvent(event); });
    return event;
  }
  await act(async () => {
    code.focus();
    selection.setBaseAndExtent(last, 2, first, 1);
    document.dispatchEvent(new Event('selectionchange'));
  });
  const text = selection.toString();
  expect(text).toContain('two');
  expect(gutterSelection()).toEqual([1, 2, 3]);
  for (const [x, to, index] of [[150, 283, 2], [250, 118, 1]]) {
    await pointer('pointerdown', x);
    expect((await pointer('mousedown', x)).defaultPrevented).toBe(true);
    await pointer('pointermove', to);
    await pointer('pointerup', to);
    const files = loadFileTabs().find(x => x.workspace === saved.workspace && x.root === saved.root)!;
    expect(files.paths[index]).toBe('2');
    expect(files.active).toBe(saved.active);
    expect(files.closed).toEqual(saved.closed);
    expect(document.activeElement).toBe(code);
    expect(container.querySelector('.file-viewer-code')).toBe(code);
    expect(gutterSelection()).toEqual([1, 2, 3]);
    expect(selection.anchorNode).toBe(last);
    expect(selection.focusNode).toBe(first);
    expect([selection.anchorOffset, selection.focusOffset, selection.toString()]).toEqual([2, 1, text]);
  }
  const add = '.file-context-bar > button';
  if (action === 'add') {
    await activate(add);
    expect(container.querySelector('.composer-quote-text')?.getAttribute('title')).toBe('one\ntwo\nthree');
    expect(container.querySelector<HTMLElement>('.composer-quote')?.dataset.quoteDetail).toBe('src/first.rs:1-3');
  } else {
    if (action === 'escape') {
      await act(async () => code.focus());
      expect(await localKey(code, 'Escape')).toBe(true);
    } else {
      await act(async () => second.focus());
      expect(await localKey(second, 'Delete')).toBe(true);
      expect(loadFileTabs().find(x => x.root === saved.root && x.workspace === saved.workspace)?.closed[0]).toBe('2');
    }
    expect(selection.isCollapsed).toBe(true);
    expect(gutterSelection()).toEqual([]);
    expect(container.querySelector('.file-viewer-code')).toBe(code);
    expect(container.querySelector<HTMLButtonElement>(add)?.disabled).toBe(true);
    expect(container.querySelector('.composer-quote')).toBeNull();
  }
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(saved.active);
  expect(bridge.invoke.mock.calls.some(([name]) => name === 'send_prompt')).toBe(false);
});

it('keeps the focused label and a logical source range on successive keyboard moves', async () => {
  const saved = await mountFileHistory();
  await pickerKey('Tab');
  await activate('[data-path="src/first.rs"]');
  const second = container.querySelector<HTMLButtonElement>('.file-tab-label[aria-label="2"]')!;
  await activate('[aria-label="Select line 2"]');
  await activate('[aria-label="Select line 3"]', 'click', { shiftKey: true });
  await act(async () => second.focus());
  for (const [direction, index] of [['ArrowRight', 2], ['ArrowLeft', 1]] as const) {
    expect(await localKey(second, direction, { altKey: true })).toBe(true);
    const files = loadFileTabs().find(x => x.workspace === saved.workspace && x.root === saved.root)!;
    expect(files.paths[index]).toBe('2');
    expect(files.active).toBe(saved.active);
    expect(files.closed).toEqual(saved.closed);
    expect(document.activeElement).toBe(second);
    expect(gutterSelection()).toEqual([2, 3]);
  }
  await activate('.file-context-bar > button');
  expect(container.querySelector('.composer-quote-text')?.getAttribute('title')).toBe('two\nthree');
  expect(container.querySelector<HTMLElement>('.composer-quote')?.dataset.quoteDetail).toBe('src/first.rs:2-3');
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(saved.active);
  expect(bridge.invoke.mock.calls.some(([name]) => name === 'send_prompt')).toBe(false);
});

it('returns to the visible active file when Delete removes a distant label after its menu closes', async () => {
  const saved = await mountFileHistory();
  await pickerKey('Tab');
  await activate('[data-path="src/first.rs"]');
  const selector = '.file-tab-label[aria-label="6"]';
  const closing = container.querySelector<HTMLButtonElement>(selector)!;
  const active = container.querySelector<HTMLButtonElement>('.file-tab-label[aria-selected=true]')!;
  const code = container.querySelector('.file-viewer-code')!;
  const list = closing.closest<HTMLElement>('.file-tabs')!;
  Object.defineProperty(list, 'clientWidth', { value: 200 });
  list.getBoundingClientRect = () => new DOMRect(0, 0, 200, 28);
  for (const cell of list.querySelectorAll<HTMLElement>('.file-tab')) {
    cell.getBoundingClientRect = () => new DOMRect([...list.children].indexOf(cell) * 100 - list.scrollLeft, 0, 100, 28);
  }
  list.scrollLeft = 500;
  list.dispatchEvent(new Event('scroll'));
  await activate(selector, 'contextmenu');
  expect(getContextMenuRequest()?.anchor).toBe(closing);
  await act(async () => {
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
  });
  expect(document.activeElement).toBe(closing);
  expect(list.scrollLeft).toBe(500);
  expect(await localKey(closing, 'Delete')).toBe(true);
  expect(closing.isConnected).toBe(false);
  expect(document.activeElement).toBe(active);
  expect(active.parentElement!.getBoundingClientRect().left).toBeGreaterThanOrEqual(-1);
  expect(await localKey(active, 'Delete', { repeat: true })).toBe(true);
  expect(loadFileTabs()[0]).toEqual({
    ...saved, paths: saved.paths.filter(p => p !== '6'), closed: ['6', ...saved.closed],
  });
  expect(container.querySelector('.file-viewer-code')).toBe(code);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(saved.active);
});

function fileTabCursor() {
  const tab = container.querySelector<HTMLButtonElement>('.file-tab-label[aria-selected=true]')!;
  const strip = tab.closest<HTMLElement>('.file-tabs')!;
  const frame = container.querySelector<HTMLElement>('.file-viewer-code-wrap')!;
  strip.getBoundingClientRect = () => new DOMRect(0, 0, 360, 28);
  tab.parentElement!.getBoundingClientRect = () => new DOMRect(4 - strip.scrollLeft, 0, 110, 28);
  frame.getBoundingClientRect = () => new DOMRect(0, 80, 360, 240);
  const row = (n: number) => frame.querySelector<HTMLButtonElement>('[data-line="' + n + '"] button')!;
  expect(tab.getAttribute('aria-keyshortcuts')).toContain('ArrowDown');
  expect(tab.getAttribute('aria-description')).toContain('current source line');
  return { tab, strip, frame, row };
}

it('moves from the selected file tab to the roving line without selecting it or replacing a range', async () => {
  const saved = await mountFileHistory();
  await pickerKey('Tab');
  await activate('[data-path="src/first.rs"]');
  const { tab, row } = fileTabCursor();
  expect(document.activeElement).toBe(tab);
  expect(await localKey(tab, 'ArrowDown')).toBe(true);
  expect(document.activeElement).toBe(row(1));
  expect(gutterSelection()).toEqual([]);
  expect(await localKey(row(1), 'ArrowDown', { shiftKey: true })).toBe(true);
  expect(gutterSelection()).toEqual([1, 2]);
  act(() => tab.focus());
  expect(await localKey(tab, 'ArrowDown')).toBe(true);
  expect(document.activeElement).toBe(row(2));
  expect(gutterSelection()).toEqual([1, 2]);
  expect(await localKey(row(2), 'ArrowDown', { shiftKey: true })).toBe(true);
  expect(gutterSelection()).toEqual([1, 2, 3]);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(saved.active);
  expect(container.querySelector('.composer-quote, [data-source-editor]')).toBeNull();
});

it('keeps the explicit line and only takes a fresh unmodified key from the visible owning tab', async () => {
  await linkedSourceTabs();
  const { tab, strip, frame, row } = fileTabCursor();
  const other = container.querySelector<HTMLButtonElement>(sourceTabB)!;
  expect(other.getAttribute('aria-keyshortcuts')).not.toContain('ArrowDown');
  act(() => other.focus());
  expect(await localKey(other, 'ArrowDown')).toBe(false);
  expect(await localKey(tab, 'ArrowDown')).toBe(false);
  expect(document.activeElement).toBe(other);
  act(() => tab.focus());
  for (const init of [{ isComposing: true }, { keyCode: 229 }, { shiftKey: true },
    { altKey: true }, { ctrlKey: true }, { metaKey: true }]) {
    expect(await localKey(tab, 'ArrowDown', init)).toBe(false);
    expect(document.activeElement).toBe(tab);
  }
  const cell = tab.parentElement!;
  cell.scrollIntoView = vi.fn();
  strip.scrollLeft = 140;
  expect(await localKey(tab, 'ArrowDown')).toBe(true);
  expect(cell.scrollIntoView).toHaveBeenCalledExactlyOnceWith({ block: 'nearest', inline: 'nearest' });
  expect(document.activeElement).toBe(tab);
  strip.scrollLeft = 0;
  expect(await localKey(tab, 'ArrowDown', { repeat: true })).toBe(true);
  expect(document.activeElement).toBe(tab);
  const cellBounds = cell.getBoundingClientRect;
  cell.getBoundingClientRect = () => new DOMRect(0, -70, 110, 28);
  await localKey(tab, 'ArrowDown');
  expect(document.activeElement).toBe(tab);
  cell.getBoundingClientRect = cellBounds;
  frame.hidden = true;
  await localKey(tab, 'ArrowDown');
  expect(document.activeElement).toBe(tab);
  frame.hidden = false;
  const bounds = frame.getBoundingClientRect;
  frame.getBoundingClientRect = () => new DOMRect(0, -410, 300, 150);
  await localKey(tab, 'ArrowDown');
  expect(document.activeElement).toBe(tab);
  frame.getBoundingClientRect = bounds;
  expect(await localKey(tab, 'ArrowDown')).toBe(true);
  expect(document.activeElement).toBe(row(2));
  expect(linkedRows()).toEqual(['2', '3']);
  expect(gutterSelection()).toEqual([]);
  expect(bridge.read).toHaveBeenCalledTimes(2);
});

it.each(['position', 'move', 'line', 'changed', 'replaced', 'selection', 'split', 'past end'])(
  'resumes a verified UTF-16 column only on the same unmodified tab (%s)', async scenario => {
    const column = scenario === 'split' ? 3 : scenario === 'past end' ? 99 : 5;
    const content = 'one\r\n\t😀item\r\nthree';
    const file = (path: string, text = content) => ({
      ...source(path), content: text, size: new TextEncoder().encode(text).length,
      outline_ticket: snapshotTicket, copy_ticket: snapshotTicket,
    });
    bridge.read.mockImplementation(async (path: string) => file(path));
    await mount('[Second](src/b.rs) [Source](src/sample.rs:2:' + column + ')');
    vi.stubGlobal('__TAURI_INTERNALS__', { metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } } });
    await activate(link);
    await activate('.file-viewer-close');
    await settleCommentFingerprint(() => activate(link + '[data-reply-link^="src/sample.rs:"]'));
    const code = () => container.querySelector<HTMLElement>('.file-viewer-code')!;
    expect(code().dataset.sourceColumn).toBe(String(column));
    if (scenario === 'line') {
      for (const target of [1, 3]) {
        await activate('.file-viewer-panel [aria-label="Go to line"]');
        const input = container.querySelector<HTMLInputElement>('.source-line-jump input')!;
        await localInput(input, String(target));
        await localKey(input, 'Enter');
      }
    }
    if (scenario === 'selection') await activate('[data-line="2"] button');
    await activate(sourceTabB);
    if (scenario === 'changed') bridge.read.mockResolvedValueOnce(file('src/sample.rs', content.replace('item', 'text')));
    if (scenario === 'replaced') bridge.read.mockResolvedValueOnce({ ...file('src/sample.rs'), copy_ticket: undefined });
    await settleCommentFingerprint(() => activate(sourceTabA));
    const { tab, row } = fileTabCursor();
    const valid = scenario === 'position' || scenario === 'move';
    const target = valid ? 2 : scenario === 'line' ? 3 : 1;
    expect(document.activeElement).toBe(tab);
    expect(code().dataset.sourceColumn).toBe(valid ? '5' : undefined);
    expect(code().dataset.sourceCursor).toBe(String(target));
    expect(code().querySelector('[data-jump]')?.getAttribute('data-line')).toBe(target === 1 ? undefined : String(target));
    expect(container.querySelector('[data-file-match], [data-selected].file-viewer-line, .composer-quote')).toBeNull();
    expect(await localKey(tab, 'ArrowDown')).toBe(true);
    expect(document.activeElement).toBe(row(target));
    if (scenario === 'move') {
      expect(await localKey(row(2), 'ArrowDown')).toBe(true);
      act(() => tab.focus());
      expect(await localKey(tab, 'ArrowDown')).toBe(true);
      expect(document.activeElement).toBe(row(3));
      expect(code().dataset.sourceColumn).toBeUndefined();
    }
    await localKey(document.activeElement as HTMLElement, 'F12', { code: 'F12' });
    const point = container.querySelector<HTMLInputElement>('.file-definition input')!;
    expect(point.value).toBe(scenario === 'move' ? '3:1' : scenario === 'position' ? '2:5' : target + ':1');
    expect(bridge.invoke.mock.calls.some(([name]) => name === 'workspace_file_definitions')).toBe(false);
    expect(bridge.read).toHaveBeenCalledTimes(4);
    expect(JSON.stringify(localStorage)).not.toContain('😀item');
  },
);

it('enters a verified passive link once and follows later deliberate cursor moves on repeated transfers', async () => {
  await linkedSourceTabs();
  await activate(sourceTabB);
  await settleCommentFingerprint(() => activate(sourceTabA));
  const { tab, row, frame } = fileTabCursor();
  expect(document.activeElement).toBe(tab);
  expect(linkedRows()).toEqual(['2', '3']);
  expect(row(1).tabIndex).toBe(0);
  const moveFromTab = async (line: number) => {
    act(() => tab.focus());
    expect(await localKey(tab, 'ArrowDown')).toBe(true);
    expect(document.activeElement).toBe(row(line));
    expect(row(line).tabIndex).toBe(0);
    expect(frame.querySelectorAll('button[tabindex="0"]')).toHaveLength(1);
    expect(frame.querySelector('.file-viewer-code')?.getAttribute('data-source-cursor')).toBe(String(line));
    expect(gutterSelection()).toEqual([]);
    expect(linkedRows()).toEqual(['2', '3']);
  };
  await moveFromTab(2);
  expect(await localKey(row(2), 'ArrowDown')).toBe(true);
  await moveFromTab(3);
  expect(await localKey(row(3), 'Home')).toBe(true);
  await moveFromTab(1);
  await moveFromTab(1);
  expect(bridge.read).toHaveBeenCalledTimes(4);
});

it.each(['edit', 'replace', 'refresh', 'move first'] as const)(
  'never replays a passive file marker over a changed target or intentional navigation (%s)', async reason => {
    await linkedSourceTabs();
    await activate(sourceTabB);
    const next = source('src/sample.rs');
    if (reason === 'edit') bridge.read.mockResolvedValueOnce({ ...next,
      content: 'one\nsix\nthree\n', copy_ticket: snapshotTicket });
    if (reason === 'replace') bridge.read.mockResolvedValueOnce(next);
    await settleCommentFingerprint(() => activate(sourceTabA));
    if (reason === 'refresh' || reason === 'move first') expect(linkedRows()).toEqual(['2', '3']);
    if (reason === 'refresh') {
      let finish!: (value: WorkspaceFileContent) => void;
      bridge.read.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
      await activate('[data-refresh-file]');
      const label = container.querySelector<HTMLButtonElement>(sourceTabA)!;
      expect(label.getAttribute('aria-keyshortcuts')).not.toContain('ArrowDown');
      act(() => label.focus());
      await localKey(label, 'ArrowDown');
      expect(document.activeElement).toBe(label);
      await act(async () => finish({ ...next, copy_ticket: snapshotTicket }));
    }
    const { tab, row } = fileTabCursor();
    if (reason === 'move first') {
      act(() => row(1).focus());
      expect(await localKey(row(1), 'End')).toBe(true);
      expect(document.activeElement).toBe(row(3));
    } else expect(linkedRows()).toEqual([]);
    act(() => tab.focus());
    expect(await localKey(tab, 'ArrowDown')).toBe(true);
    expect(document.activeElement).toBe(row(reason === 'move first' ? 3 : 1));
    expect(gutterSelection()).toEqual([]);
    expect(bridge.read).toHaveBeenCalledTimes(reason === 'refresh' ? 5 : 4);
  },
);

it.each(['collapse', 'replace'])('preserves native source selection unless a new one wins focus (%s)', async reason => {
  const saved = await mountFileHistory();
  await pickerKey('Tab');
  await activate('[data-path="src/first.rs"]');
  const { tab, row } = fileTabCursor();
  const selection = document.getSelection()!;
  const endpoint = (n: number) => document.createTreeWalker(
    row(n).nextElementSibling!, NodeFilter.SHOW_TEXT,
  ).nextNode()!;
  const first = endpoint(1), last = endpoint(3);
  await act(async () => {
    selection.setBaseAndExtent(last, 2, first, 1);
    document.dispatchEvent(new Event('selectionchange'));
  });
  expect(gutterSelection()).toEqual([1, 2, 3]);
  const text = selection.toString();
  row(3).addEventListener('focus', () => {
    if (reason === 'collapse') selection.removeAllRanges();
    else selection.setBaseAndExtent(first, 0, first, 3);
  }, { once: true });
  expect(await localKey(tab, 'ArrowDown')).toBe(true);
  expect(document.activeElement).toBe(row(3));
  expect(selection.anchorNode).toBe(reason === 'collapse' ? last : first);
  expect(selection.focusNode).toBe(first);
  expect([selection.anchorOffset, selection.focusOffset, selection.toString()])
    .toEqual(reason === 'collapse' ? [2, 1, text] : [0, 3, 'one']);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(saved.active);
});

it('retires the tab to source shortcut while a new read, Find or a nested file picker owns the viewer', async () => {
  const saved = await mountFileHistory();
  await pickerKey('Tab');
  await activate('[data-path="src/first.rs"]');
  const { tab } = fileTabCursor();
  await pickerKey('p');
  const field = container.querySelector<HTMLInputElement>('.quick-open-input')!;
  expect(document.activeElement).toBe(field);
  expect(tab.getAttribute('aria-keyshortcuts')).not.toContain('ArrowDown');
  await localKey(tab, 'ArrowDown');
  expect(document.activeElement).toBe(field);
  await localKey(field, 'Escape');
  await act(async () => { await new Promise<void>(resolve => requestAnimationFrame(() => resolve())); });
  act(() => tab.focus());
  await pickerKey('f');
  expect(tab.getAttribute('aria-keyshortcuts')).not.toContain('ArrowDown');
  const find = document.activeElement as HTMLInputElement;
  expect(find.tagName).toBe('INPUT');
  await localKey(tab, 'ArrowDown');
  expect(document.activeElement).toBe(find);
  await localKey(find, 'Escape');
  let finish!: (value: WorkspaceFileContent) => void;
  bridge.read.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  await activate('.file-tab-label[aria-label="2"]');
  const next = container.querySelector<HTMLButtonElement>('.file-tab-label[aria-selected=true]')!;
  expect(next.getAttribute('aria-label')).toBe('2');
  expect(next.getAttribute('aria-keyshortcuts')).not.toContain('ArrowDown');
  act(() => next.focus());
  await localKey(tab, 'ArrowDown');
  await localKey(next, 'ArrowDown');
  expect(document.activeElement).toBe(next);
  await act(async () => finish(source('2')));
  expect(document.activeElement).toBe(next);
  expect(fileTabCursor().tab).toBe(next);
  expect(await localKey(next, 'ArrowDown')).toBe(true);
  expect(document.activeElement).toBe(fileTabCursor().row(1));
  expect(bridge.read.mock.calls).toEqual([[saved.active], ['2']]);
});

async function fileSearchDraft() {
  const original = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation((cmd, args) => cmd === 'search_workspace_files' ?
    Promise.resolve(treeListing([snapPath, otherSource]).files) : original(cmd, args));
  await mount('Files');
  const field = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
  act(() => field.focus());
  typeDraft(field, 'Keep the draft');
  field.setSelectionRange(1, 9, 'backward');
  return field;
}

async function cancelFileSearch(field: HTMLTextAreaElement, target: HTMLInputElement) {
  expect(document.activeElement).toBe(target);
  expect(await localKey(target, 'Escape')).toBe(true);
  await act(async () => { await new Promise<void>(resolve => requestAnimationFrame(() => resolve())); });
  expect(target.isConnected).toBe(false);
  expect(document.activeElement).toBe(field);
  expect([field.value, field.selectionStart, field.selectionEnd, field.selectionDirection])
    .toEqual(['Keep the draft', 1, 9, 'backward']);
  expect(bridge.read).not.toHaveBeenCalled();
  expect(bridge.invoke.mock.calls.some(([name]) => /send_prompt|steer|queue/.test(name))).toBe(false);
}

it.each(['palette', 'commands', 'switcher'] as const)(
  'transfers the original draft from the %s to Quick Open and back without an incidental read', async origin => {
    const field = await fileSearchDraft();
    await pickerKey(origin === 'switcher' ? 'o' : 'k', { shiftKey: origin === 'commands' });
    const input = container.querySelector<HTMLInputElement>('.palette-search-input')!;
    expect(document.activeElement).toBe(input);
    expect(input.getAttribute('aria-keyshortcuts')).toContain('Control+P');
    await localInput(input, 'notes');
    input.setSelectionRange(1, 3, 'backward');
    const mod = { ctrlKey: true, code: 'KeyP' };
    expect(await localKey(input, 'p', { ...mod, repeat: true })).toBe(true);
    expect(document.activeElement).toBe(input);
    expect([input.value, input.selectionStart, input.selectionEnd, input.selectionDirection])
      .toEqual(['notes', 1, 3, 'backward']);
    expect(await localKey(input, 'p', mod)).toBe(true);
    expect(input.isConnected).toBe(false);
    const files = container.querySelector<HTMLInputElement>('.quick-open-input')!;
    expect(files.value).toBe('');
    expect(container.querySelectorAll('[aria-modal="true"]')).toHaveLength(1);
    expect(await localKey(files, 'p', { ...mod, repeat: true })).toBe(true);
    await cancelFileSearch(field, files);
  },
);

it('honors reassigned file shortcuts only in the focused root palette, including a cancelled sequence', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ keymapOverrides: {
    quickOpen: ['F2 F3', 'F8'], commandPalette: ['Mod+K', 'F2 F4'],
  } }));
  const field = await fileSearchDraft();
  for (const route of [['F2', 'F3'], ['F8']]) {
    await pickerKey('k');
    const input = container.querySelector<HTMLInputElement>('.palette-search-input')!;
    expect(document.activeElement).toBe(input);
    expect(await localKey(input, 'p', { ctrlKey: true, code: 'KeyP' })).toBe(false);
    expect(await localKey(input, 'F2')).toBe(true);
    const hint = () => container.querySelector('.shortcut-sequence-hint')?.textContent;
    expect(hint()).toContain('F3');
    expect(hint()).not.toContain('F4');
    expect(await localKey(input, 'F4')).toBe(false);
    expect(await localKey(input, 'F2')).toBe(true);
    expect(await localKey(input, 'Escape')).toBe(true);
    expect(hint()).toBeUndefined();
    expect(document.activeElement).toBe(input);
    for (const key of route) expect(await localKey(input, key)).toBe(true);
    expect(input.isConnected).toBe(false);
    await cancelFileSearch(field, container.querySelector<HTMLInputElement>('.quick-open-input')!);
  }
});

it('does not transfer a pending file sequence to a project filter or another modal', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ keymapOverrides: { quickOpen: ['F2 F3', 'F8'] } }));
  await fileSearchDraft();
  await pickerKey('o');
  const input = container.querySelector<HTMLInputElement>('.palette-search-input')!;
  expect(await localKey(input, 'F2')).toBe(true);
  expect(await localKey(input, 'o', { code: 'KeyO', ctrlKey: true })).toBe(true);
  expect(input.getAttribute('aria-label')).toBe('Filter by project name or folder');
  expect(await localKey(input, 'F3')).toBe(false);
  expect(await localKey(input, 'F8')).toBe(false);
  expect(document.activeElement).toBe(input);
  expect(await localKey(input, 'Escape')).toBe(true);
  expect(await localKey(input, 'F2')).toBe(true);
  const request = { id: 'prompt', action: 'read', target: snapPath, session_id: SESSION_ID } as const;
  await act(async () => bridge.agent?.({ payload: { type: 'permission_requested', request } }));
  await localKey(input, 'F3');
  await localKey(input, 'F8');
  expect(container.querySelector('.quick-open-input, .file-viewer-layer')).toBeNull();
  expect(bridge.read).not.toHaveBeenCalled();
  expect(bridge.invoke.mock.calls.some(([name]) => name === 'send_prompt')).toBe(false);
});

it.each([
  ['k', false, 'Command palette'], ['p', true, 'Command palette'], ['k', true, 'Commands'],
  ['o', false, 'Quick switcher'], ['o', true, 'Projects'],
] as const)('transfers workspace file search to %s (shift %s) and restores the original editor from %s',
  async (letter, shiftKey, title) => {
    const field = await fileSearchDraft();
    await pickerKey('p');
    const input = container.querySelector<HTMLInputElement>('.quick-open-input')!;
    await localInput(input, 'notes');
    input.setSelectionRange(1, 3, 'backward');
    const route = { ctrlKey: true, shiftKey, code: 'Key' + letter.toUpperCase() };
    expect(await localKey(input, letter, { ...route, repeat: true })).toBe(true);
    expect([input.value, input.selectionStart, input.selectionEnd, input.selectionDirection])
      .toEqual(['notes', 1, 3, 'backward']);
    expect(await localKey(input, letter, route)).toBe(true);
    expect(input.isConnected).toBe(false);
    const search = container.querySelector<HTMLInputElement>('.palette-search-input')!;
    expect(search.value).toBe('');
    expect(search.closest('[role=dialog]')?.getAttribute('aria-label')).toBe(title);
    expect(container.querySelectorAll('[aria-modal=true]')).toHaveLength(1);
    expect(await localKey(search, letter, { ...route, repeat: true })).toBe(true);
    await cancelFileSearch(field, search);
  },
);

it('preserves one original focus target across repeated search mode switches and independent custom prefixes', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ keymapOverrides: {
    quickOpen: ['F2 F3', 'F8'], commandPalette: ['F2 F4', 'F7 F9'], searchCommands: ['F1'],
  } }));
  const field = await fileSearchDraft();
  const query = () => container.querySelector<HTMLInputElement>('.palette-search-input')!;
  const press = (key: string) => localKey(query(), key);
  expect(await localKey(field, 'F8')).toBe(true);
  const first = query();
  expect(first.matches('.quick-open-input')).toBe(true);
  expect(await press('F2')).toBe(true);
  expect(container.querySelector('.shortcut-sequence-hint')?.textContent).not.toContain('F4');
  expect(await press('F4')).toBe(false);
  expect(await press('F6')).toBe(false);
  expect(document.activeElement).toBe(first);
  expect(await press('F7')).toBe(true);
  expect(await press('Escape')).toBe(true);
  expect(document.activeElement).toBe(first);
  for (const [route, label] of [
    [['F7', 'F9'], 'Command palette'], [['F8'], 'Quick open file'],
    [['F1'], 'Commands'], [['F2', 'F3'], 'Quick open file'],
  ] as const) {
    const origin = query();
    for (const key of route) expect(await press(key), key).toBe(true);
    expect(origin.isConnected).toBe(false);
    expect(document.activeElement).toBe(query());
    expect(query().closest('[role=dialog]')?.getAttribute('aria-label')).toBe(label);
  }
  await cancelFileSearch(field, query());
});

it('blocks global search through a suspended viewer, its file histories or an incomplete key sequence', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ keymapOverrides: { searchCommands: ['F7 F9'] } }));
  const saved = await mountFileHistory();
  await pickerKey('Tab');
  await activate('[data-path="src/first.rs"]');
  const source = container.querySelector('.file-viewer-code')!;
  const origin = container.querySelector<HTMLButtonElement>('[aria-label="Open another file"]')!;
  act(() => origin.focus());
  await activate('[aria-label="Open another file"]');
  const input = container.querySelector<HTMLInputElement>('.quick-open-input')!;
  for (const scope of ['workspace', 'open', 'closed']) {
    expect(container.querySelector<HTMLElement>('[data-file-scope]')!.dataset.fileScope).toBe(scope);
    expect(await localKey(input, 'k', { ctrlKey: true, code: 'KeyK' })).toBe(false);
    expect(await localKey(input, 'F7')).toBe(false);
    expect(await localKey(input, 'F9')).toBe(false);
    expect(container.querySelector('.shortcut-sequence-hint')).toBeNull();
    expect(document.activeElement).toBe(input);
    expect(await localKey(input, 'Tab', { ctrlKey: true })).toBe(true);
  }
  expect(await localKey(input, 'Escape')).toBe(true);
  await act(async () => { await new Promise<void>(resolve => requestAnimationFrame(() => resolve())); });
  expect(document.activeElement).toBe(origin);
  expect(container.querySelector('.file-viewer-code')).toBe(source);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(saved.active);
});

it.each([
  ['p', false, 'Quick open file', 'k', true], ['k', true, 'Commands', 'p', false],
  ['o', true, 'Projects', 'k', false], ['o', false, 'Quick switcher', 'p', false],
  ['k', false, 'Command palette', 'o', false],
] as const)('dismisses the edit menu inside %s (shift %s) before switching away from %s',
  async (letter, shiftKey, title, shortcut, shifted) => {
    const field = await fileSearchDraft();
    await pickerKey(letter, { shiftKey });
    const bar = () => container.querySelector<HTMLInputElement>('.palette-search-input')!;
    const input = bar();
    const mode = () => bar().closest('[role=dialog]')?.getAttribute('aria-label');
    expect(mode()).toBe(title);
    await localInput(input, 'notes');
    input.setSelectionRange(1, 3, 'backward');
    await act(async () => {
      input.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
    });
    const item = document.activeElement as HTMLElement;
    expect(item.closest('#edit-context-menu')).not.toBeNull();
    const chord = { ctrlKey: true, code: 'Key' + shortcut.toUpperCase(), shiftKey: shifted };
    expect(await localKey(item, 'Control', { ctrlKey: true })).toBe(false);
    if (shifted) expect(await localKey(item, 'Shift', { ctrlKey: true, shiftKey: true })).toBe(false);
    expect(document.activeElement).toBe(item);
    expect(await localKey(item, shortcut, chord)).toBe(true);
    expect(getContextMenuRequest()).toBeNull();
    expect(document.activeElement).toBe(input);
    expect(bar()).toBe(input);
    expect(mode()).toBe(title);
    expect([input.value, input.selectionStart, input.selectionEnd, input.selectionDirection])
      .toEqual(['notes', 1, 3, 'backward']);
    await localKey(input, shortcut, { ...chord, repeat: true });
    expect(mode()).toBe(title);
    expect(document.activeElement).toBe(input);
    expect(await localKey(input, shortcut, chord)).toBe(true);
    expect(mode()).toBe(shortcut === 'p' ? 'Quick open file' : shortcut === 'o' ? 'Quick switcher' :
      shifted ? 'Commands' : 'Command palette');
    await cancelFileSearch(field, bar());
  },
);

it.each(['p', 'k', 'o'])('opens a file range through the %s picker without extending the selection into chat', async letter => {
  const field = await fileSearchDraft();
  await pickerKey(letter);
  const { searches, filterTurn } = watchFilterSearch(() => [snapPath]);
  const input = container.querySelector<HTMLInputElement>('.palette-search-input')!;
  await filterTurn(() => localInput(input, 'lines.rs#L1-L2'));
  await localInput(input, 'lines.rs#L2-L3');
  expect(bridge.read).not.toHaveBeenCalled();
  expect(searches).toEqual(['lines.rs']);
  expect(await localKey(input, 'Enter')).toBe(true);
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(snapPath);
  expect(Array.from(container.querySelectorAll('[data-jump-range]'), row => row.getAttribute('data-line')))
    .toEqual(['2', '3']);
  expect(container.querySelector('.file-viewer-line[data-selected], [data-source-column], .composer-quote')).toBeNull();
  expect(document.activeElement?.getAttribute('aria-label')).toBe('Select line 2');
  expect(field.value).toBe('Keep the draft');
});

it.each(['palette', 'switcher'] as const)('continues the %s file query in Quick Open without reading a file on arrival', async mode => {
  const field = await fileSearchDraft();
  const paths = Array.from({ length: 14 }, (_, i) => 'src/atlas' + i + '.rs');
  let compact = true;
  const { searches, filterTurn } = watchFilterSearch(() => compact ? paths.slice(0, 8) : paths);
  await pickerKey(mode === 'palette' ? 'k' : 'o');
  const input = container.querySelector<HTMLInputElement>('.palette-search-input')!;
  await filterTurn(() => localInput(input, 'atlas:2:3'));
  expect(container.querySelectorAll('.palette-file-row')).toHaveLength(8);
  const more = container.querySelector<HTMLButtonElement>('[data-search-files]')!;
  expect(more.textContent).toBe('Search in Quick Open');
  expect(await localKey(input, 'Tab', { shiftKey: true })).toBe(true);
  expect(document.activeElement).toBe(more);
  expect(await localKey(more, 'Enter', { repeat: true })).toBe(true);
  expect(await localKey(more, ' ', { isComposing: true })).toBe(true);
  expect(document.activeElement).toBe(more);
  compact = false;
  await filterTurn(() => activate('[data-search-files]'));
  const target = container.querySelector<HTMLInputElement>('.quick-open-input')!;
  expect(target.value).toBe('atlas:2:3');
  expect(document.activeElement).toBe(target);
  expect(container.querySelectorAll('.quick-open-row')).toHaveLength(14);
  expect(searches).toEqual(['atlas', 'atlas']);
  const calls = bridge.invoke.mock.calls.filter(([name]) => name === 'search_workspace_files').map(([, args]) => args);
  expect(calls.map(({ limit }) => limit)).toEqual([8, 50]);
  expect(calls[1].request.consumer).not.toBe(calls[0].request.consumer);
  expect(calls[1].expectedWorkspace).toBe('/work/demo');
  expect(bridge.read).not.toHaveBeenCalled();
  if (mode === 'palette') return cancelFileSearch(field, target);
  const last = '.quick-open-row[data-path="src/atlas13.rs"]';
  expect(container.querySelector(last)?.getAttribute('aria-description')).toBe('Line 2, column 3');
  await activate(last);
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(paths[13]);
  expect(document.activeElement?.getAttribute('aria-label')).toBe('Select line 2');
  await localKey(document.activeElement as HTMLElement, 'Escape');
  await act(async () => { await new Promise<void>(resolve => requestAnimationFrame(() => resolve())); });
  expect(document.activeElement).toBe(field);
  expect([field.value, field.selectionStart, field.selectionEnd, field.selectionDirection])
    .toEqual(['Keep the draft', 1, 9, 'backward']);
});
it.each([true, false])('retires file expansion during a watch refresh, returning only owned focus (%s)', async owned => {
  let field!: HTMLTextAreaElement;
  const scheduled = await holdWatchDuring(async () => { field = await fileSearchDraft(); });
  const paths = Array.from({ length: 8 }, (_, i) => 'src/atlas' + i + '.rs');
  const { filterTurn, searches } = watchFilterSearch(() => paths);
  await pickerKey('k');
  const input = container.querySelector<HTMLInputElement>('.palette-search-input')!;
  await filterTurn(() => localInput(input, 'atlas:3'));
  input.setSelectionRange(1, 4, 'backward');
  const action = container.querySelector<HTMLButtonElement>('[data-search-files]')!;
  const clear = container.querySelector<HTMLButtonElement>('.palette-clear')!;
  act(() => {
    action.focus();
    action.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true }));
    if (!owned) clear.focus();
  });
  paths.pop();
  await changeSource('src/atlas7.rs');
  expect(scheduled.size).toBeGreaterThan(0);
  await filterTurn(async () => {
    await act(async () => { for (const timer of [...scheduled.values()]) timer.run(); });
  });
  expect(action.isConnected).toBe(false);
  act(() => action.click());
  expect(container.querySelector('.quick-open-input')).toBeNull();
  expect(document.activeElement).toBe(owned ? input : clear);
  expect([input.value, input.selectionStart, input.selectionEnd, input.selectionDirection])
    .toEqual(['atlas:3', 1, 4, 'backward']);
  expect(searches).toEqual(['atlas', 'atlas']);
  act(() => input.focus());
  await cancelFileSearch(field, input);
});

it.each(['open', 'dismiss', 'clear'])('keeps Quick Open usable during a pending retry and respects %s', async next => {
  const field = await fileSearchDraft();
  await pickerKey('p');
  const original = bridge.invoke.getMockImplementation()!;
  let failed!: () => void;
  let retried!: () => void;
  let resolve!: (files: ReturnType<typeof treeListing>['files']) => void;
  const first = new Promise<void>(ack => { failed = ack; });
  const second = new Promise<void>(ack => { retried = ack; });
  const pending = new Promise<ReturnType<typeof treeListing>['files']>(finish => { resolve = finish; });
  let attempts = 0;
  bridge.invoke.mockImplementation((name, args) => {
    if (name !== 'search_workspace_files' || args.query !== 'lines') return original(name, args);
    if (++attempts === 1) {
      failed();
      return Promise.reject(new Error('Index unavailable'));
    }
    retried();
    return pending;
  });
  const input = container.querySelector<HTMLInputElement>('.quick-open-input')!;
  await localInput(input, 'lines:2:3');
  await act(async () => { await first; });
  input.setSelectionRange(1, 4, 'backward');
  const button = container.querySelector<HTMLButtonElement>('.quick-open-error button')!;
  expect(await localKey(input, 'Tab', { shiftKey: true })).toBe(true);
  expect(document.activeElement).toBe(button);
  expect(await localKey(button, 'Enter', { repeat: true })).toBe(true);
  expect(await localKey(button, 'Enter')).toBe(false);
  act(() => { button.click(); });
  expect(document.activeElement).toBe(input);
  expect([input.value, input.selectionStart, input.selectionEnd, input.selectionDirection])
    .toEqual(['lines:2:3', 1, 4, 'backward']);
  await act(async () => { await second; });
  expect(await localKey(input, 'Enter')).toBe(true);
  expect(bridge.read).not.toHaveBeenCalled();
  const clear = container.querySelector<HTMLButtonElement>('.quick-open-clear')!;
  if (next === 'dismiss') await cancelFileSearch(field, input);
  if (next === 'clear') act(() => { clear.focus(); });
  await act(async () => resolve(treeListing([snapPath]).files));
  const calls = bridge.invoke.mock.calls.filter(([name, args]) =>
    name === 'search_workspace_files' && args.query === 'lines').map(([, args]) => args);
  expect(calls).toHaveLength(2);
  expect(calls[1]).toMatchObject({
    expectedWorkspace: '/work/demo', limit: 50,
    request: { consumer: calls[0].request.consumer, sequence: calls[0].request.sequence + 1 },
  });
  expect(bridge.read).not.toHaveBeenCalled();
  if (next === 'dismiss') {
    expect(document.activeElement).toBe(field);
    expect(container.querySelector('.quick-open-panel')).toBeNull();
    expect(bridge.invoke.mock.calls.some(([name]) => name === 'cancel_workspace_file_search')).toBe(true);
    return;
  }
  expect(document.activeElement).toBe(next === 'clear' ? clear : input);
  if (next === 'clear') {
    act(() => { input.focus(); });
    return cancelFileSearch(field, input);
  }
  expect(await localKey(input, 'Enter', { repeat: true })).toBe(true);
  expect(bridge.read).not.toHaveBeenCalled();
  expect(await localKey(input, 'Enter')).toBe(true);
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith(snapPath);
  expect(document.activeElement?.getAttribute('aria-label')).toBe('Select line 2');
  await localKey(document.activeElement as HTMLElement, 'Escape');
  await act(async () => { await new Promise<void>(done => requestAnimationFrame(() => done())); });
  expect(document.activeElement).toBe(field);
  expect([field.value, field.selectionStart, field.selectionEnd, field.selectionDirection])
    .toEqual(['Keep the draft', 1, 9, 'backward']);
});

it.each([
  ['p', false, 'Quick open file'], ['k', false, 'Command palette'], ['k', true, 'Commands'],
  ['o', false, 'Quick switcher'], ['o', true, 'Projects'], ['F8', false, 'Quick open file'],
  ['d', false, 'Quick open file'],
] as const)('routes %s (shift %s) through a live Files edit menu and restores its range from %s',
  async (key, shiftKey, title) => {
    if (key === 'F8' || key === 'd') {
      localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ keymapOverrides: { quickOpen: ['F8', 'Mod+D'] } }));
    }
    await openDockFiles();
    const { filterTurn } = watchFilterSearch(() => [snapPath]);
    const field = container.querySelector<HTMLInputElement>('.files-filter input')!;
    act(() => { field.focus(); });
    await filterTurn(() => localInput(field, 'lines'));
    field.setSelectionRange(1, 4, 'backward');
    await activate('.files-filter input', 'contextmenu');
    const item = document.activeElement as HTMLElement;
    expect(item.closest('#edit-context-menu')).not.toBeNull();
    const ctrlKey = key !== 'F8';
    if (ctrlKey) await localKey(item, 'Control', { ctrlKey });
    if (shiftKey) await localKey(item, 'Shift', { ctrlKey, shiftKey });
    expect(document.activeElement).toBe(item);
    expect(await localKey(item, key, { ctrlKey, shiftKey })).toBe(true);
    expect(getContextMenuRequest()).toBeNull();
    const bar = () => container.querySelector<HTMLInputElement>('.palette-search-input')!;
    expect(document.activeElement).toBe(bar());
    expect(bar().closest('[role=dialog]')?.getAttribute('aria-label')).toBe(title);
    if (key === 'p') {
      expect(await localKey(bar(), 'k', { ctrlKey })).toBe(true);
      expect(bar().closest('[role=dialog]')?.getAttribute('aria-label')).toBe('Command palette');
      expect(await localKey(bar(), 'p', { ctrlKey })).toBe(true);
      expect(bar().closest('[role=dialog]')?.getAttribute('aria-label')).toBe(title);
    }
    expect(await localKey(bar(), 'Escape')).toBe(true);
    await act(async () => { await new Promise<void>(done => requestAnimationFrame(() => done())); });
    expect(document.activeElement).toBe(field);
    expect([field.value, field.selectionStart, field.selectionEnd, field.selectionDirection])
      .toEqual(['lines', 1, 4, 'backward']);
    expect(bridge.read).not.toHaveBeenCalled();
    expect(bridge.invoke.mock.calls.some(([name]) => /send_prompt|steer|queue/.test(name))).toBe(false);
  },
);

it('keeps the Files filter when dismissing a held or unbound menu key and ignores a retired menu', async () => {
  await openDockFiles();
  const field = container.querySelector<HTMLInputElement>('.files-filter input')!;
  act(() => { field.focus(); });
  for (const key of ['d', 'k', 'p']) {
    await activate('.files-filter input', 'contextmenu');
    const item = document.activeElement as HTMLElement;
    expect(item.closest('#edit-context-menu')).not.toBeNull();
    if (key === 'p') act(() => { field.dispatchEvent(new Event('input', { bubbles: true })); });
    expect(await localKey(item, key, { ctrlKey: true, repeat: key === 'k' })).toBe(key !== 'd');
    expect(getContextMenuRequest()).toBeNull();
    expect(container.querySelector('.palette-search-input')).toBeNull();
    if (key === 'p') expect(document.activeElement).not.toBe(field);
    else expect(document.activeElement).toBe(field);
    expect(bridge.read).not.toHaveBeenCalled();
  }
});

it('cycles public switcher scopes within a search and returns to the original draft through Quick Open', async () => {
  const field = await fileSearchDraft();
  await pickerKey('o');
  const input = container.querySelector<HTMLInputElement>('.palette-search-input')!;
  const selection = () => container.querySelector('.quick-switch-tabs [aria-selected=true]')?.id;
  await localInput(input, 'lines');
  input.setSelectionRange(1, 4, 'backward');
  const calls = bridge.invoke.mock.calls.length;
  for (const [shiftKey, id] of [
    [false, 'sessions'], [false, 'projects'], [false, 'commands'], [false, 'quick'],
    [true, 'commands'], [true, 'projects'], [true, 'sessions'], [true, 'quick'],
  ] as const) {
    for (const repeat of [false, true]) {
      expect(await localKey(input, 'Tab', { ctrlKey: true, shiftKey, repeat })).toBe(true);
      expect(selection()).toBe('quick-switch-' + id);
      expect(document.activeElement).toBe(input);
      expect([input.value, input.selectionStart, input.selectionEnd, input.selectionDirection])
        .toEqual(['lines', 1, 4, 'backward']);
    }
  }
  expect(bridge.invoke.mock.calls.slice(calls).some(([name]) =>
    /open_workspace|load_session|new_session|archive_session|send_prompt/.test(name))).toBe(false);
  expect(await localKey(input, 'p', { ctrlKey: true })).toBe(true);
  const files = container.querySelector<HTMLInputElement>('.quick-open-input')!;
  expect(await localKey(files, 'Tab', { ctrlKey: true })).toBe(true);
  expect(container.querySelector('.quick-open-panel')?.getAttribute('data-file-scope')).toBe('open');
  await cancelFileSearch(field, files);
});

it('uses the reassigned Ctrl+Tab route instead of changing a quick switcher scope', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ keymapOverrides: {
    nextTab: [], prevTab: [], quickOpen: ['Ctrl+Tab'],
  } }));
  const field = await fileSearchDraft();
  await pickerKey('o');
  const input = container.querySelector<HTMLInputElement>('.palette-search-input')!;
  await localInput(input, 'lines');
  expect(container.querySelector('.quick-switch-tabs')?.getAttribute('aria-keyshortcuts')).toBeNull();
  expect(input.getAttribute('aria-description')).not.toContain('Ctrl+Tab');
  expect(await localKey(input, 'Tab', { ctrlKey: true, repeat: true })).toBe(true);
  expect(document.activeElement).toBe(input);
  expect(await localKey(input, 'Tab', { ctrlKey: true })).toBe(true);
  const files = container.querySelector<HTMLInputElement>('.quick-open-input')!;
  expect(files.value).toBe('');
  await cancelFileSearch(field, files);
});
