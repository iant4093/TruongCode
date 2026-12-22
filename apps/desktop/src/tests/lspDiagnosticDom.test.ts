// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { WorkspaceFileContent } from '../contract';
import { MESSAGE_ID, session, snapshot, SESSION_ID_2, userMessage } from './fixtures';

type Receive = (event: { payload: unknown }) => void;
const bridge = vi.hoisted(() => ({ invoke: vi.fn(), listeners: new Map<string, Receive>() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: bridge.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, callback: Receive) => {
    bridge.listeners.set(name, callback);
    return () => { if (bridge.listeners.get(name) === callback) bridge.listeners.delete(name); };
  },
}));

const project = '/work/alpha';
const chat = session();
const other = '/work/other';
const source: WorkspaceFileContent = {
  path: 'src/main.txt', dir: 'src', name: 'main.txt', binary: false, truncated: false,
  extension: 'txt', language: null, content: 'hello\nx👩🏽‍💻y\n', mtime_ms: 7, size: 42,
};
const path = project + '/' + source.path;
const issue = { path, severity: 'error', line: 2, column: 3, message: 'Check /PRIVATE/My Folder/src/main.txt' };
const read = vi.fn();
let container: HTMLElement;
let root: Root;
const find = (selector: string) => container.querySelector<HTMLElement>(selector);
const open = () => find('.diag-open')!;
const viewer = () => find('.file-viewer-code');
async function settlePanels() {
  // The source check awaits format code. Only its successful React
  // commit starts loading WorkspaceReaders, including on a cold start.
  await act(async () => { await vi.dynamicImportSettled(); });
  await act(async () => { await vi.dynamicImportSettled(); });
}

async function click(node: HTMLElement) {
  await act(async () => { node.click(); });
  await settlePanels();
}

async function waitForSource() {
  await vi.waitFor(async () => {
    await settlePanels();
    expect(find('.file-viewer-line[data-jump] .file-viewer-text')?.textContent).toBe('x👩🏽‍💻y');
  }, { timeout: 4000 });
}

const emit = (event: string, payload: unknown) => act(async () => { bridge.listeners.get(event)!({ payload }); });
const report = (rows = [issue], sessionId = chat.id) => emit('agent-event', {
  type: 'diagnostics_updated', session_id: sessionId, path, diagnostics: rows,
});

beforeEach(async () => {
  localStorage.clear();
  bridge.listeners.clear();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  Object.defineProperty(HTMLElement.prototype, 'scrollIntoView', { configurable: true, value: vi.fn() });
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  vi.stubGlobal('requestAnimationFrame', (run: FrameRequestCallback) => { queueMicrotask(() => run(1)); return 1; });
  read.mockReset().mockResolvedValue(source);
  bridge.invoke.mockReset().mockImplementation(async (name: string, args: unknown) => {
    switch (name) {
      case 'bootstrap': return snapshot({
        workspace_path: project, session: chat, sessions: [chat], messages: [userMessage(MESSAGE_ID, 'Check the build')],
      });
      case 'read_workspace_file': return read(args);
      case 'workspace_file_stat': return { path: source.path, exists: true, size: 42, mtime_ms: 7 };
      case 'get_home_overview': return { workspace_path: project, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': return [{ path: other, name: 'Other', session_count: 0, updated_at: 22 }];
      case 'open_workspace': return snapshot({ workspace_path: other, session: null, sessions: [] });
      case 'list_empty_sessions': case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected ' + name);
    }
  });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => { root.render(createElement(App)); });
  await click(find('.inspector-trigger')!);
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Reflect.deleteProperty(HTMLElement.prototype, 'scrollIntoView');
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
  expect(bridge.invoke.mock.calls.filter(([cmd]) => ['read_workspace_media', 'send_prompt', 'new_session'].includes(cmd)))
    .toEqual([]);
});

it('keeps bounded pages inert until explicit activation and jumps by UTF-16 offset', async () => {
  await report(Array.from({ length: 40 }, () => issue));
  expect(container.querySelectorAll('.diag-open')).toHaveLength(16);
  expect(find('.diag-path')?.textContent).toBe(source.path);
  expect(find('.diag-list')?.textContent).not.toMatch(/PRIVATE|alpha/);
  await click(find('.diag-pages button:last-child')!);
  expect(find('#inspector-diag-title')?.parentElement?.textContent).toContain('17–32');
  expect(read).not.toHaveBeenCalled();
  await click(open());
  await waitForSource();
  expect(read.mock.calls).toEqual([[{ path: source.path, expectedWorkspace: project }]]);
  expect(viewer()?.getAttribute('aria-description')).toBe('Line 2, column 3 highlighted');
  expect(find('.file-viewer-line[data-jump]')?.getAttribute('data-line')).toBe('2');
  read.mockResolvedValue({ ...source, content: 'replaced source' });
  await click(find('.file-viewer-refresh')!);
  expect(find('.file-viewer-line[data-jump]')).toBeNull();
  expect(viewer()?.textContent).toContain('replaced source');
  expect(read).toHaveBeenLastCalledWith({ path: source.path, expectedWorkspace: project });
});

it('refuses another session, mismatched report, missing, moved, binary and out-of-bounds targets', async () => {
  await report([issue], SESSION_ID_2);
  expect(open()).toBeNull();
  await report([{ ...issue, path: '/private/elsewhere' }]);
  expect(open()).toBeNull();
  await report();
  for (const patch of [{ binary: true }, { extension: 'pdf' }, { path: 'different.txt' }, { content: 'short' }]) {
    read.mockResolvedValueOnce({ ...source, ...patch });
    await click(open());
    expect(viewer()).toBeNull();
  }
  read.mockRejectedValueOnce(new Error('/PRIVATE/secret'));
  await click(open());
  expect(container.textContent).not.toContain('PRIVATE');
  expect(read).toHaveBeenCalledTimes(5);
  expect(find('.file-viewer-layer')).toBeNull();
});

it.each(['replacement', 'clear', 'closed', 'focus', 'watch', 'project'])(
  'never steals focus or inserts a file tab after %s while a read is pending', async (change) => {
    await report();
    const anchor = open();
    let resume!: (value: WorkspaceFileContent) => void;
    read.mockReturnValueOnce(new Promise((resolve) => { resume = resolve; }));
    await click(anchor);
    expect(read).toHaveBeenCalledOnce();
    if (change === 'replacement') await report();
    if (change === 'clear') await report([]);
    if (change === 'closed') await click(find('.inspector-trigger')!);
    if (change === 'focus') await act(async () => find('.composer-input')!.focus());
    if (change === 'watch') await emit('workspace-files-changed', {
      workspace: project, paths: [{ path: 'renamed', from: source.path, kind: 'renamed' }], count: 1, seq: 1,
    });
    if (change === 'project') {
      await act(async () => {
        window.dispatchEvent(new KeyboardEvent('keydown', {
          key: 'o', code: 'KeyO', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
        }));
      });
      await click(find('.palette-project-row[data-path="' + other + '"]')!);
      expect(bridge.invoke).toHaveBeenCalledWith('open_workspace', { path: other });
    }
    await act(async () => resume(source));
    await settlePanels();
    expect(find('.file-viewer-layer')).toBeNull();
    expect(viewer()).toBeNull();
    if (change === 'focus') expect(document.activeElement).toBe(find('.composer-input'));
    if (change === 'replacement') expect(anchor.isConnected).toBe(false);
  },
);

it('uses the same bound route after a failed refresh and drops a stale jump on Retry', async () => {
  await report();
  await click(open());
  await waitForSource();
  expect(viewer()).not.toBeNull();
  read.mockRejectedValueOnce(new Error('/PRIVATE/file'));
  await click(find('.file-viewer-refresh')!);
  expect(viewer()).toBeNull();
  expect(container.textContent).not.toContain('PRIVATE');
  const retry = [...container.querySelectorAll('button')].find((node) => node.textContent?.trim() === 'Retry');
  await click(retry!);
  expect(viewer()).not.toBeNull();
  expect(find('.file-viewer-line[data-jump]')).toBeNull();
  expect(read.mock.calls).toEqual(Array.from({ length: 3 }, () => [{ path: source.path, expectedWorkspace: project }]));
});
