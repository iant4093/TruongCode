// @vitest-environment jsdom
import { act, createElement, useLayoutEffect } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import type { AgentEvent, PendingSecretRequest, SessionReview, WorkspaceFileContent, WorkspaceSnapshot } from '../contract';
import type { TerminalLeaderConfig } from '../lib/terminalLeader';
import {
  SESSION_ID, SESSION_ID_2, assistantMessage, session, snapshot, textPart, toolCallPart,
  toolMessage, toolResultPart, userMessage,
} from './fixtures';

const bridge = vi.hoisted(() => ({
  invoke: vi.fn(), read: vi.fn(), external: vi.fn(),
  leader: undefined as TerminalLeaderConfig | undefined,
  secret: null as null | ((event: { payload: PendingSecretRequest }) => void),
  agent: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: bridge.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('../components/TerminalPanel', () => ({
  TerminalPanel: ({ leader, onConnected }: { leader?: TerminalLeaderConfig; onConnected?: () => void }) => {
    useLayoutEffect(() => { onConnected?.(); }, [onConnected]);
    bridge.leader = leader;
    return null;
  },
}));
vi.mock('../lib/tauri', async (importOriginal) => ({
  ...await importOriginal<typeof import('../lib/tauri')>(), openExternalUrl: bridge.external,
}));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof bridge.agent | typeof bridge.secret) => {
    if (name === 'agent-event') bridge.agent = receive as typeof bridge.agent;
    if (name === 'secret-requested') bridge.secret = receive as typeof bridge.secret;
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
  bridge.secret = null;
  bridge.leader = undefined;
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
  if (container.querySelector('.file-viewer-layer .deferred-panel-status')) {
    await act(async () => { await vi.dynamicImportSettled(); });
  }
  return event;
}

async function openReview() {
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'R', code: 'KeyR', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
    }));
  });
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(container.querySelector('.review-diff-pane')).toBeTruthy();
}

it('opens encoded Markdown only on activation through the guarded viewer and restores the link focus', async () => {
  await mount('[**source**](file:///work/demo/src/file%20name.rs#L2-L3)');
  expect(container.querySelector(link)?.getAttribute('title')).toBe('Open src/file name.rs at line 2');
  expect(container.querySelector('.md-body [href]')).toBeNull();
  expect(bridge.read).not.toHaveBeenCalled();
  expect((await activate(link + ' strong')).defaultPrevented).toBe(true);
  expect(bridge.invoke).toHaveBeenCalledWith('read_workspace_file', { path: 'src/file name.rs' });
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

async function openGuide(content: string) {
  bridge.read.mockResolvedValueOnce(markdown('docs/guide.md', content));
  await mount('[Guide](docs/guide.md)');
  await activate(link);
  expect(container.querySelector(previewLink)).not.toBeNull();
}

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

it('does not carry an unfinished source range into the next chat', async () => {
  let finish!: (file: WorkspaceFileContent) => void;
  bridge.read.mockReturnValueOnce(new Promise<WorkspaceFileContent>((resolve) => { finish = resolve; }));
  await mount('[Bounded](src/old.rs#L1-L3)');
  await activate(link);
  const next = session({ id: SESSION_ID_2 });
  displayed = snapshot({ workspace_path: '/work/demo', session: next, sessions: [next] });
  await act(async () => bridge.agent?.({
    payload: { type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 },
  }));
  await act(async () => finish(source('src/old.rs')));
  expect(container.querySelector('.file-viewer-layer')).toBeNull();
  expect(container.querySelector('[data-jump-range]')).toBeNull();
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
