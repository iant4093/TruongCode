// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { WorkspaceMedia } from '../contract';
import type { ImageDocument, imageSession } from '../lib/markdownImage';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import {
  assistantMessage, MESSAGE_ID, MESSAGE_ID_2, SESSION_ID, SESSION_ID_2, session, snapshot, textPart, userMessage,
} from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(), read: vi.fn(),
  views: [] as { owner: ImageDocument; session: ReturnType<typeof imageSession> }[],
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
// jsdom deliberately cannot dispatch trusted clicks. Exercise the actual
// ownership checks at the read boundary without altering event handling.
vi.mock('../lib/markdownImage', async load => {
  const actual = await load<typeof import('../lib/markdownImage')>();
  return {
    ...actual,
    imageSession(owner: ImageDocument, refresh?: () => void) {
      const session = actual.imageSession(owner, refresh);
      host.views.push({ owner, session });
      return session;
    },
  };
});

const source = 'Here is the screenshot ![Plot](art.png).';
const picture = { path: 'art.png', mime: 'image/png', alt: 'Plot' };
const base64 = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGOYysDwHwADWAGV+ErUsAAAAABJRU5ErkJggg==';
const media: WorkspaceMedia = {
  path: picture.path, name: picture.path, mime: picture.mime, bytes: atob(base64).length, mtime_ms: 1, base64,
};
const chats = [session(), session({ id: SESSION_ID_2, title: 'Other' })];
const displayed = (id: string) => snapshot({
  session: chats.find(chat => chat.id === id), sessions: chats,
  messages: [userMessage(MESSAGE_ID, 'Review', 1, id), assistantMessage(MESSAGE_ID_2, [textPart(source)], 2, id)],
});

let root: Root;
let container: HTMLDivElement;
let anchor: HTMLButtonElement;
const scroll = Element.prototype.scrollIntoView;
const button = () => container.querySelector<HTMLButtonElement>('.turn-feed .md-picture-action')!;
const create = vi.fn();
function box(node: HTMLElement, top: number, height: number) {
  node.getBoundingClientRect = () => new DOMRect(0, top, 500, height);
}
beforeEach(async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  vi.stubGlobal('URL', class extends URL { static createObjectURL = create; });
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    openTabs: [{ id: 'one', sessionId: SESSION_ID }, { id: 'two', sessionId: SESSION_ID_2 }], activeTabId: 'one',
  }));
  host.views.length = 0;
  host.read.mockReset().mockResolvedValue(media);
  host.invoke.mockReset().mockImplementation(async (name: string, args) => {
    switch (name) {
      case 'get_session_archives': return {};
      case 'bootstrap': return displayed(SESSION_ID);
      case 'load_session': case 'open_session_anywhere': return displayed(args.sessionId);
      case 'read_workspace_media': return host.read(args);
      case 'get_home_overview': return { workspace_path: '/work/demo', projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions': case 'list_projects': case 'pending_questions':
      case 'prune_empty_sessions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native request ' + name);
    }
  });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root.render(createElement(App)));
  anchor = button();
  box(anchor, 100, 32);
  box(container.querySelector<HTMLElement>('.workbench-scroll')!, 50, 300);
  expect(host.views.at(-1)!.owner.current(anchor)).toBe(true);
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
  localStorage.clear();
  Element.prototype.scrollIntoView = scroll;
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  expect(create).not.toHaveBeenCalled();
  expect(host.invoke.mock.calls.filter(([name]) => ['send_prompt', 'read_workspace_file'].includes(name))).toEqual([]);
});

it('requires a focused, connected and visible owner both before the read and when its response arrives', async () => {
  const view = host.views.at(-1)!;
  expect(view.owner.current()).toBe(false);
  expect(view.owner.current(anchor.cloneNode(true) as HTMLElement)).toBe(false);
  anchor.click();
  box(anchor, 390, 32);
  await view.session.load(0, picture, anchor);
  view.owner.open(picture.path, anchor);
  box(anchor, 100, 32);
  anchor.closest('.turn')!.setAttribute('inert', '');
  await view.session.load(0, picture, anchor);
  anchor.closest('.turn')!.removeAttribute('inert');
  vi.mocked(document.hasFocus).mockReturnValue(false);
  await view.session.load(0, picture, anchor);
  vi.mocked(document.hasFocus).mockReturnValue(true);
  expect(host.read).not.toHaveBeenCalled();
  const pending = view.session.load(0, picture, anchor);
  expect(host.read).toHaveBeenCalledExactlyOnceWith({ path: picture.path, expectedWorkspace: '/work/demo' });
  box(anchor, 10, 32);
  await pending;
  expect(view.session.get(0)).toBe('error');
});

it('retires pending work on a chat switch even when the message IDs, image path and workspace are identical', async () => {
  const before = host.views.at(-1)!;
  let finish!: (value: WorkspaceMedia) => void;
  host.read.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  const read = before.session.load(0, picture, anchor);
  const tab = container.querySelector<HTMLElement>('[role=tab][data-session-id="' + SESSION_ID_2 + '"]')!;
  await act(async () => tab.click());
  const after = button();
  box(after, 100, 32);
  box(container.querySelector<HTMLElement>('.workbench-scroll')!, 50, 300);
  expect(host.views.at(-1)!.owner.current(after)).toBe(true);
  expect(before.owner.current(anchor)).toBe(false);
  expect(before.owner.current(after)).toBe(false);
  before.owner.open(picture.path, after);
  finish(media);
  await read;
  expect(before.session.get(0)).toBeUndefined();
  expect(host.read).toHaveBeenCalledTimes(1);
  expect(container.querySelector('.workbench-scroll img[src]')).toBeNull();
  expect([...container.querySelectorAll('img[src]')].map(node => node.getAttribute('src'))).toEqual(['/app-icon.png']);
});
