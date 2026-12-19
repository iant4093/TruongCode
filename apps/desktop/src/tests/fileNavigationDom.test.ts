// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, SessionReview, WorkspaceFileContent, WorkspaceSnapshot } from '../contract';
import {
  SESSION_ID, SESSION_ID_2, assistantMessage, session, snapshot, textPart, toolCallPart,
  toolMessage, toolResultPart, userMessage,
} from './fixtures';

const bridge = vi.hoisted(() => ({
  invoke: vi.fn(), read: vi.fn(), external: vi.fn(),
  agent: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: bridge.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
vi.mock('../lib/tauri', async (importOriginal) => ({
  ...await importOriginal<typeof import('../lib/tauri')>(), openExternalUrl: bridge.external,
}));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof bridge.agent) => {
    if (name === 'agent-event') bridge.agent = receive;
    return () => {};
  },
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const originalScroll = Element.prototype.scrollIntoView;
let displayed: WorkspaceSnapshot;
let review: SessionReview;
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
  bridge.external.mockReset().mockResolvedValue(undefined);
  bridge.read.mockReset().mockImplementation(async (path: string) => source(path));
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
      case 'review_changes': return review;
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
  return event;
}

async function openReview() {
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'R', code: 'KeyR', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
    }));
  });
  expect(container.querySelector('.review-diff-pane')).toBeTruthy();
}

it('opens encoded Markdown only on activation through the guarded viewer and restores the link focus', async () => {
  await mount('[**source**](file:///work/demo/src/file%20name.rs#L2-L3)');
  expect(container.querySelector(link)?.getAttribute('title')).toBe('Open src/file name.rs at line 2');
  expect(container.querySelector('.md-body [href]')).toBeNull();
  expect(bridge.read).not.toHaveBeenCalled();
  expect((await activate(link + ' strong')).defaultPrevented).toBe(true);
  expect(bridge.invoke).toHaveBeenCalledWith('read_workspace_file', { path: 'src/file name.rs' });
  expect(container.querySelector('.file-viewer-line[data-jump]')?.textContent).toContain('two');
  expect(container.querySelector('.file-tabs [aria-selected=true]')?.getAttribute('aria-label')).toBe('src/file name.rs');
  await activate('button[aria-label="Close file viewer"]');
  await act(async () => { await new Promise<void>((done) => requestAnimationFrame(() => done())); });
  expect(document.activeElement).toBe(container.querySelector(link));
  expect(bridge.external).not.toHaveBeenCalled();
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

it('opens a completed tool call at its read offset without replacing the inspector', async () => {
  await mount('Done.', true);
  await activate('.tool-summary-toggle');
  expect(container.querySelector('.tool-step-main')?.getAttribute('title')).toContain('inspector');
  expect(bridge.read).not.toHaveBeenCalled();
  await activate('.tool-open-file');
  expect(bridge.read).toHaveBeenCalledExactlyOnceWith('src/sample.rs');
  expect(container.querySelector('.file-viewer-line[data-jump]')?.textContent).toContain('three');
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

it('does not offer a file action for review data from a different chat', async () => {
  review.session_id = SESSION_ID_2;
  await mount('Done.');
  await openReview();
  expect(container.querySelector('.review-open-file')).toBeNull();
  expect(bridge.read).not.toHaveBeenCalled();
});
