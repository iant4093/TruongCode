// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { panelOrigin, panelTarget } from '../lib/panelFocus';
import { MESSAGE_ID, NOW, SESSION_ID_2, session, snapshot, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/DeferredPanels', async (original) => ({
  ...await original<typeof import('../components/DeferredPanels')>(),
  FilesPanel: () => null, Inspector: () => null, ReviewPanel: () => null,
  TerminalPanel: ({ open, onClosePanel }: { open: boolean; onClosePanel: () => void }) =>
    createElement('aside', { className: 'terminal-panel', hidden: !open },
      createElement('button', { className: 'hide-terminal', onClick: onClosePanel }, 'Hide terminal')),
}));

const primary = session({ title: 'Alpha' });
const second = session({ id: SESSION_ID_2, title: 'Beta' });
const page = (row: typeof primary) => snapshot({
  session: row, sessions: [primary, second], messages: [userMessage(MESSAGE_ID, 'Question', NOW, row.id)],
});
let root: Root;
let host: HTMLElement;
const one = (selector: string) => document.querySelector<HTMLElement>(selector)!;
const prompt = () => one('.composer-input') as HTMLTextAreaElement;
const focus = (selector: string) => act(async () => one(selector).focus());
const click = (selector: string) => act(async () => one(selector).click());
const tick = () => act(async () => { await new Promise((resolve) => window.setTimeout(resolve, 0)); });
function press(key: string, init: KeyboardEventInit = {}) {
  document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', {
    key, ...init, bubbles: true, cancelable: true,
  }));
}
const key = (key: string, init?: KeyboardEventInit) => act(async () => press(key, init));
const files = () => key('\\', { ctrlKey: true, code: 'Backslash' });
const terminal = () => key('j', { ctrlKey: true, code: 'KeyJ' });
const scrollIntoView = Element.prototype.scrollIntoView;

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  Element.prototype.scrollIntoView = scrollIntoView;
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
  expect(invoke.mock.calls.filter(([cmd]) => ['send_prompt', 'cancel_turn', 'new_session', 'terminal_write'].includes(cmd))).toEqual([]);
});

async function mount(screenReader = 'off') {
  const openTabs = [primary, second].map((row) => ({ id: row.title, sessionId: row.id }));
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    openTabs, activeTabId: primary.title, screenReader, interfaceLayout: 'side', rememberChatPanels: false,
  }));
  invoke.mockReset().mockImplementation(async (cmd: string) => {
    switch (cmd) {
      case 'get_session_archives': return {};
      case 'bootstrap': return page(primary);
      case 'load_session': return page(second);
      case 'screen_reader_active': return false;
      case 'get_home_overview': return { workspace_path: '/work/demo', projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'list_empty_sessions': case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected command ' + cmd);
    }
  });
  await act(async () => root.render(createElement(App)));
  await focus('.composer-input');
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(prompt(), 'pending edit');
    prompt().dispatchEvent(new Event('input', { bubbles: true }));
    prompt().setSelectionRange(1, 6, 'backward');
  });
}

function selectedPrompt() {
  expect(document.activeElement).toBe(prompt());
  expect(prompt().value).toBe('pending edit');
  expect([prompt().selectionStart, prompt().selectionEnd, prompt().selectionDirection]).toEqual([1, 6, 'backward']);
}

it.each(['files', 'review', 'inspector'])('keeps the opening selection across dock changes ending on %s', async (tab) => {
  await mount();
  await files();
  await tick();
  expect(document.activeElement?.id).toBe('dock-tab-files');
  if (tab === 'review') await key('ArrowRight');
  if (tab === 'inspector') await key('End');
  expect(document.activeElement?.id).toBe('dock-tab-' + tab);
  await key('Escape');
  await tick();
  expect(one('.workspace-dock').getAttribute('aria-hidden')).toBe('true');
  selectedPrompt();
});

it('remembers direct and compact header triggers and keeps reader headings reachable', async () => {
  await mount('on');
  await click('[data-dock-toggle]');
  await tick();
  await key('End');
  await key('Escape');
  await tick();
  expect(document.activeElement).toBe(one('[data-dock-toggle]'));
  await click('.header-more');
  await click('[data-menu-item="files"]');
  await tick();
  await click('[aria-label="Close dock"]');
  await tick();
  expect(document.activeElement).toBe(one('.header-more'));
  await focus('.composer-input');
  await key('F6');
  selectedPrompt();
  prompt().setSelectionRange(6, 6);
  await key('F6');
  expect(document.activeElement).toBe(one('[data-session-heading]'));
  await files();
  await tick();
  await key('Escape');
  await tick();
  expect(document.activeElement).toBe(one('[data-session-heading]'));
});

it('remembers terminal and dock openers independently and does not target hidden terminals', async () => {
  await mount();
  await files();
  await tick();
  await focus('.sidebar-brand');
  await terminal();
  await focus('.hide-terminal');
  await terminal();
  await tick();
  expect(document.activeElement).toBe(one('.sidebar-brand'));
  expect(one('.terminal-panel').hidden).toBe(true);
  await focus('#dock-tab-files');
  await key('Escape');
  await tick();
  selectedPrompt();
  await terminal();
  await focus('.hide-terminal');
  await click('.hide-terminal');
  await tick();
  selectedPrompt();
});

it('does not override a focused editor, a new pointer choice, a modal, or a window blur', async () => {
  await mount();
  await click('[data-dock-toggle]');
  await tick();
  await focus('.composer-input');
  await files();
  await tick();
  selectedPrompt();
  await files();
  await tick();
  await act(async () => { press('Escape'); one('.sidebar-brand').focus(); });
  await tick();
  expect(document.activeElement).toBe(one('.sidebar-brand'));
  await terminal();
  await focus('.hide-terminal');
  await act(async () => {
    one('.hide-terminal').click();
    press('k', { ctrlKey: true, code: 'KeyK' });
  });
  await tick();
  expect(document.activeElement?.closest('.palette-panel')).toBeTruthy();
  await key('Escape');
  await act(async () => { await new Promise(requestAnimationFrame); });
  await focus('.composer-input');
  await files();
  await tick();
  await act(async () => { press('Escape'); window.dispatchEvent(new Event('blur')); });
  await tick();
  expect(document.activeElement).toBe(document.body);
});

it('forgets a connected opener after a chat switch while a panel is still showing', async () => {
  await mount();
  await focus('.sidebar-brand');
  await files();
  await tick();
  await focus('.composer-input');
  await key('2', { ctrlKey: true, code: 'Digit2' });
  await tick();
  expect(one('[data-session-heading]').textContent).toBe('Beta');
  expect(one('.workspace-dock').getAttribute('aria-hidden')).toBe('false');
  await focus('#dock-tab-files');
  await key('Escape');
  await tick();
  expect(document.activeElement).toBe(one('[data-dock-trigger="files"]'));
  expect(prompt().value).toBe('');
});

it('excludes transient, panel-owned, detached, disabled or concealed elements from restoration', () => {
  const el = document.createElement('button');
  host.appendChild(el);
  const origin = panelOrigin('A', el);
  expect(panelTarget(origin)).toBe(el);
  host.className = 'terminal-panel';
  expect(panelTarget(panelOrigin('A', el))).toBeNull();
  host.className = 'workspace-dock';
  expect(panelTarget(panelOrigin('A', el))).toBeNull();
  host.className = '';
  host.setAttribute('role', 'menu');
  expect(panelTarget(panelOrigin('A', el))).toBeNull();
  host.removeAttribute('role');
  el.disabled = true;
  expect(panelTarget(origin)).toBeNull();
  el.disabled = false;
  host.hidden = true;
  expect(panelTarget(origin)).toBeNull();
  host.hidden = false;
  el.remove();
  expect(panelTarget(origin)).toBeNull();
});

it('does not bounce in and out of a panel while its toggle key is held', async () => {
  await mount();
  await files();
  await tick();
  await key('\\', { ctrlKey: true, code: 'Backslash', repeat: true });
  expect(document.activeElement?.id).toBe('dock-tab-files');
  await key('Escape');
  await tick();
  selectedPrompt();
  await terminal();
  await focus('.hide-terminal');
  await key('j', { ctrlKey: true, code: 'KeyJ', repeat: true });
  expect(document.activeElement).toBe(one('.hide-terminal'));
  expect(one('.terminal-panel').hidden).toBe(false);
  await terminal();
  await tick();
  selectedPrompt();
  await key('j', { ctrlKey: true, code: 'KeyJ', repeat: true });
  expect(one('.terminal-panel').hidden).toBe(true);
});

it('returns a nested terminal to the visible dock tab without losing the original dock opener', async () => {
  await mount();
  await files();
  await tick();
  expect(document.activeElement?.id).toBe('dock-tab-files');
  await terminal();
  await focus('.hide-terminal');
  await terminal();
  await tick();
  expect(document.activeElement?.id).toBe('dock-tab-files');
  await key('Escape');
  await tick();
  selectedPrompt();
});
