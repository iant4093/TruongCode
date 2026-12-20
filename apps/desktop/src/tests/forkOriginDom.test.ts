// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, SessionDto, WorkspaceSnapshot } from '../contract';
import { draftStorageKey, loadDrafts, saveDrafts } from '../lib/drafts';
import { setFieldValue } from '../lib/fieldEdit';
import { session, snapshot, userMessage, SESSION_ID_2 } from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(), open: vi.fn(),
  event: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof host.event) => {
    if (name === 'agent-event') host.event = receive;
    return () => {};
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const source = session({ title: 'Original notes' });
const copy = session({ id: SESSION_ID_2, title: 'Try another approach', fork_origin: {
  session_id: source.id, boundary: { type: 'before', message_id: 'old-id' }, copied_messages: 6,
} });
const view = (row: SessionDto) => snapshot({
  sessions: [source, copy], session: row,
  messages: [userMessage('visible', row.title + ' content', 123, row.id)],
});
let container: HTMLElement;
let root: Root;
let displayed: WorkspaceSnapshot;
const originalScroll = Element.prototype.scrollIntoView;
const one = (selector: string) => container.querySelector<HTMLElement>(selector)!;
const editor = () => one('.composer-input') as HTMLTextAreaElement;
const sourceLink = () => one('.fork-chat-link[aria-label^="Open source"]') as HTMLButtonElement;
const copies = () => one('.fork-copies-toggle');
const copyLink = () => one('.fork-chat-link[aria-label^="Open copy"]');
const click = (element: HTMLElement) => act(async () => element.click());
const draft = (text: string) => act(async () => {
  editor().focus();
  setFieldValue(editor(), text, text.length);
});

beforeEach(() => {
  localStorage.clear();
  host.event = null;
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  host.open.mockReset().mockImplementation(async ({ sessionId }) =>
    view(sessionId === source.id ? source : copy));
  host.invoke.mockReset().mockImplementation(async (name: string, args) => {
    switch (name) {
      case 'bootstrap': return displayed;
      case 'load_fork_relative': return host.open(args);
      case 'get_home_overview': return { workspace_path: displayed.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected host command ' + name);
    }
  });
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

async function mount(initial = view(copy)) {
  displayed = initial;
  await act(async () => root.render(createElement(App)));
}

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = originalScroll;
  localStorage.clear();
  vi.unstubAllGlobals();
  for (const name of ['load_session', 'open_session_anywhere', 'send_prompt', 'fork_session', 'cancel_turn']) {
    expect(host.invoke.mock.calls.some(([command]) => command === name)).toBe(false);
  }
});

it('opens both directions through the guarded command, preserving each unsent draft and keyboard disclosure', async () => {
  saveDrafts({ [draftStorageKey(source.id)]: 'Source draft' });
  await mount();
  await draft('Draft for this fork');
  expect(sourceLink().textContent).toContain('Original notes');
  expect(sourceLink().textContent).toContain('6 messages copied before the selected prompt');
  expect(one('.workbench-scroll .fork-origin')).toBeNull();
  await click(sourceLink());
  expect(host.open).toHaveBeenCalledWith({
    sessionId: source.id, fromSessionId: copy.id, workspace: '/work/demo',
  });
  expect(editor().value).toBe('Source draft');
  expect(one('.turn-bubble-text').textContent).toBe(source.title + ' content');
  await draft('Edited original draft');
  expect(copies().textContent).toContain('1 fork');
  expect(copyLink()).toBeNull();
  await click(copies());
  expect(copies().getAttribute('aria-expanded')).toBe('true');
  expect(copyLink().textContent).toContain(copy.title);
  await act(async () => {
    copyLink().focus();
    copyLink().dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
  });
  expect(document.activeElement).toBe(copies());
  expect(copyLink()).toBeNull();
  await click(copies());
  await click(copyLink());
  expect(host.open).toHaveBeenLastCalledWith({
    sessionId: copy.id, fromSessionId: source.id, workspace: '/work/demo',
  });
  expect(editor().value).toBe('Draft for this fork');
  expect(loadDrafts()[draftStorageKey(source.id)]).toBe('Edited original draft');
  expect(one('.turn-bubble-text').textContent).toBe(copy.title + ' content');
});

it('keeps the relationship visible after a rewind to empty without claiming a current divergence point', async () => {
  await mount({ ...view(copy), messages: [] });
  expect(one('.new-thread-stage .fork-chat-link')).toBe(sourceLink());
  expect(one('.turn')).toBeNull();
  await draft('After rewind');
  await click(sourceLink());
  expect(loadDrafts()[draftStorageKey(copy.id)]).toBe('After rewind');
  expect(editor().value).toBe('');
  expect(one('.turn-bubble-text').textContent).toBe(source.title + ' content');
});

it('retires a deleted or moved link and leaves the active tab, transcript and draft intact', async () => {
  await mount();
  await draft('Do not move');
  const message = 'These chats are no longer linked in this workspace.';
  host.open.mockRejectedValueOnce(message);
  await click(sourceLink());
  expect(host.open).toHaveBeenCalledOnce();
  expect(one('.fork-origin')).toBeNull();
  expect(container.textContent).toContain(message);
  expect(editor().value).toBe('Do not move');
  expect(one('.turn-bubble-text').textContent).toBe(copy.title + ' content');
});

it('distinguishes a retryable host error from a stale relationship and guards duplicate clicks', async () => {
  await mount();
  host.open.mockRejectedValueOnce('Storage is unavailable');
  await click(sourceLink());
  expect(container.textContent).toContain('Storage is unavailable');
  expect(sourceLink().disabled).toBe(false);
  let finish!: (value: WorkspaceSnapshot) => void;
  host.open.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await click(sourceLink());
  expect(sourceLink().disabled).toBe(true);
  await click(sourceLink());
  await draft('While opening');
  expect(host.open).toHaveBeenCalledTimes(2);
  await act(async () => finish(view(source)));
  expect(loadDrafts()[draftStorageKey(copy.id)]).toBe('While opening');
  expect(editor().value).toBe('');
});

it('rejects a wrong destination, worker or unrelated transcript without showing private content', async () => {
  await mount();
  await draft('Private draft');
  host.open.mockResolvedValueOnce(view(session({ id: 'foreign', title: 'A private chat' })))
    .mockResolvedValueOnce(view({ ...source, parent_id: 'worker' }))
    .mockResolvedValueOnce({ ...view(source), messages: [userMessage('m', 'A private chat', 1, 'foreign')] });
  for (let i = 0; i < 3; i++) {
    await click(sourceLink());
    expect(one('.turn-bubble-text').textContent).toBe(copy.title + ' content');
    expect(container.textContent).not.toContain('A private chat');
    expect(editor().value).toBe('Private draft');
    expect(container.textContent).toContain('The returned chat does not match this fork.');
  }
});

it('keeps a running fork streaming while its source is displayed and restores the right turn', async () => {
  const running = (row: SessionDto) => ({
    ...view(row), busy: row.id === copy.id, running_session_id: copy.id, running_session_ids: [copy.id],
  });
  host.open.mockImplementation(async ({ sessionId }) => running(sessionId === source.id ? source : copy));
  await mount(running(copy));
  await click(sourceLink());
  await act(async () => host.event?.({
    payload: { type: 'text_delta', session_id: copy.id, message_id: 'reply', delta: 'Reply for my fork' },
  }));
  expect(one('.workbench-scroll').textContent).not.toContain('Reply for my fork');
  await click(copies());
  await click(copyLink());
  expect(one('.md-streaming').textContent).toContain('Reply for my fork');
  expect(one('.turn-bubble-text').textContent).toBe(copy.title + ' content');
  expect(container.querySelectorAll('.turn-bubble-text')).toHaveLength(1);
});

it('does not navigate away while a file is loading or waiting in the composer', async () => {
  await mount();
  const input = one('[data-testid=composer-pdf-input]');
  const file = new File(['%PDF-1.7\n%%EOF'], 'review.pdf', { type: 'application/pdf' });
  Object.defineProperty(input, 'files', { value: [file] });
  const read = vi.spyOn(FileReader.prototype, 'readAsDataURL');
  try {
    await act(async () => {
      input.dispatchEvent(new Event('change', { bubbles: true }));
      const reader = read.mock.contexts[0] as FileReader;
      sourceLink().click();
      await new Promise((done) => reader.addEventListener('loadend', done, { once: true }));
    });
  } finally {
    read.mockRestore();
  }
  expect(sourceLink().disabled).toBe(true);
  expect(sourceLink().title).toContain('staged context');
  await click(sourceLink());
  expect(host.open).not.toHaveBeenCalled();
  expect(one('.composer-attachment-document').textContent).toContain('review.pdf');
});
