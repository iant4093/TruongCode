// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { useTabHints } from '../components/TabHints';
import { draftStorageKey, saveDrafts } from '../lib/drafts';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { TAB_SECTIONS_KEY } from '../lib/tabSections';
import { MESSAGE_ID, NOW, session, snapshot, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const slots = Array.from({ length: 11 }, (_, i) => ({ id: 'view-' + i }));
const digits = () => Array.from(document.querySelectorAll('.tab-digit'), (node) => node.textContent).join('');
const tick = (ms = 400) => act(() => { vi.advanceTimersByTime(ms); });
const ctrl = { ctrlKey: true };
let container: HTMLElement;
let root: Root;

function keyboard(key: string, options: KeyboardEventInit = {}, type = 'keydown', target: EventTarget = window) {
  const event = new KeyboardEvent(type, { bubbles: true, cancelable: true, key, ...options });
  act(() => { target.dispatchEvent(event); });
  return event;
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  localStorage.clear();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
  localStorage.clear();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

function Strip({ mac, blocked }: { mac: boolean; blocked: boolean }) {
  const numbers = useTabHints(slots, mac, blocked);
  return slots.map(({ id }) => createElement('div', {
    key: id, role: 'tab', 'aria-keyshortcuts': numbers.shortcut(id),
  }, numbers.badge(id)));
}

function mount(mac = false, blocked = false) {
  act(() => root.render(createElement(Strip, { mac, blocked })));
}

describe('tab modifier hint lifecycle', () => {
  it.each([false, true])('shows just the fixed slots after 400ms and never consumes input (mac=%s)', (mac) => {
    mount(mac);
    const mod = mac ? 'Meta' : 'Control';
    const held = mac ? { metaKey: true } : ctrl;
    keyboard(mac ? 'Control' : 'Meta', mac ? ctrl : { metaKey: true });
    tick();
    expect(digits()).toBe('');
    expect(keyboard(mod, held).defaultPrevented).toBe(false);
    tick(399);
    expect(digits()).toBe('');
    keyboard(mod, { ...held, repeat: true });
    tick(1);
    expect(digits()).toBe('123456789');
    expect(Array.from(container.children, (node) => node.getAttribute('aria-keyshortcuts')))
      .toEqual([...Array.from('123456789', (n) => mod + '+' + n), null, null]);
    expect(container.querySelectorAll('.tab-digit[aria-hidden=true]')).toHaveLength(9);
    for (const key of ['1', '9']) {
      const options = { ...held, code: 'Digit' + key };
      expect(keyboard(key, options).defaultPrevented).toBe(false);
      keyboard(key, options, 'keyup');
      expect(digits()).toBe('123456789');
    }
    keyboard(mod, {}, 'keyup');
    expect(digits()).toBe('');
  });

  it('cancels early digits, other chords, modifiers, repeat and composing input', () => {
    mount();
    for (const action of [
      () => keyboard('1', ctrl),
      () => keyboard('Shift', { ...ctrl, shiftKey: true }),
      () => keyboard('Meta', { ...ctrl, metaKey: true }),
      () => keyboard('AltGraph', { ...ctrl, altKey: true }),
      () => keyboard('Control', {}, 'keyup'),
      () => keyboard('Dead', ctrl),
      () => keyboard('1', { ...ctrl, isComposing: true }),
      () => keyboard('Control', { ...ctrl, keyCode: 229 }),
    ]) {
      keyboard('Control', ctrl);
      tick(380);
      action();
      keyboard('Control', { ...ctrl, repeat: true });
      tick();
      expect(digits()).toBe('');
    }
    for (const key of ['0', 'a', 'Escape']) {
      keyboard('Control', ctrl);
      tick();
      expect(digits()).toBe('123456789');
      keyboard(key, ctrl);
      expect(digits()).toBe('');
    }
  });

  it('rechecks focus and late shortcut capture before displaying, including armed Find by key', () => {
    mount();
    const button = document.createElement('button');
    button.className = 'shortcut-filter-capture';
    container.append(button);
    button.focus();
    button.addEventListener('keydown', (e) => e.preventDefault(), { once: true });
    keyboard('Control', ctrl, 'keydown', button);
    tick();
    expect(digits()).toBe('');
    keyboard('Control', ctrl, 'keydown', button);
    button.setAttribute('aria-pressed', 'true');
    tick();
    expect(digits()).toBe('');
    button.remove();
    keyboard('Control', ctrl);
    vi.mocked(document.hasFocus).mockReturnValue(false);
    tick();
    expect(digits()).toBe('');
  });

  it('clears pending and visible hints on blur, selection, paste, visibility, overlay and unmount', () => {
    mount();
    for (const type of ['blur', 'pointerdown', 'dragstart', 'contextmenu', 'input', 'paste', 'visibilitychange', 'pagehide']) {
      for (const delay of [374, 420]) {
        keyboard('Control', ctrl);
        tick(delay);
        act(() => { (type === 'visibilitychange' ? document : window).dispatchEvent(new Event(type)); });
        tick();
        expect(digits()).toBe('');
      }
    }
    keyboard('Control', ctrl);
    mount(false, true);
    mount();
    tick();
    expect(digits()).toBe('');
    keyboard('Control', ctrl);
    tick();
    expect(digits()).toBe('123456789');
    mount(false, true);
    expect(digits()).toBe('');
    mount();
    keyboard('Control', ctrl);
    act(() => root.render(null));
    expect(vi.getTimerCount()).toBe(0);
    keyboard('Control', ctrl);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('yields to terminal, browser, protected forms, shortcut capture and IME', () => {
    mount();
    for (const className of ['terminal-panel', 'browser-panel', 'xterm', 'shortcut-recording-hint', 'composer-popup']) {
      const node = document.createElement('button');
      node.className = className;
      container.append(node);
      node.focus();
      keyboard('Control', ctrl, 'keydown', node);
      tick();
      expect(digits()).toBe('');
      node.remove();
    }
    const input = document.createElement('input');
    input.type = 'password';
    container.append(input);
    keyboard('Control', ctrl);
    tick(250);
    input.focus();
    tick();
    expect(digits()).toBe('');
    input.remove();
    window.dispatchEvent(new Event('compositionstart'));
    keyboard('Control', ctrl);
    tick();
    expect(digits()).toBe('');
    window.dispatchEvent(new Event('compositionend'));
    keyboard('Control', ctrl);
    tick();
    expect(digits()).toBe('123456789');
  });
});

const sessions = ['Alpha', 'Beta', 'Gamma', 'Delta'].map((title, i) =>
  session({ id: String(i + 1).repeat(8) + '-1111-4111-8111-111111111111', title }));
const tabRows = () => Array.from(container.querySelectorAll<HTMLElement>('[role=tab][data-tab-id]'));
const composer = () => container.querySelector<HTMLTextAreaElement>('.composer-input')!;

async function workbench(layout: string) {
  const openTabs = sessions.map((s) => ({ id: s.title, sessionId: s.id }));
  openTabs.push({ id: 'Delta2', sessionId: sessions[3]!.id });
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    openTabs, activeTabId: 'Alpha', interfaceLayout: layout, keymapOverrides: { nextTab: [], prevTab: [] },
  }));
  localStorage.setItem(TAB_SECTIONS_KEY, JSON.stringify([{
    id: 'first', name: 'Build', workspace: '/work/demo', folded: true, recentFolded: false,
    members: sessions.slice(0, 3).map((row) => row.id),
  }]));
  saveDrafts({ [draftStorageKey(sessions[0]!.id)]: 'Keep this draft' });
  invoke.mockReset().mockImplementation(async (name: string, args?: { sessionId: string }) => {
    switch (name) {
      case 'get_session_archives': return {};
      case 'bootstrap':
      case 'load_session': {
        const current = name === 'bootstrap' ? sessions[0]! : sessions.find((s) => s.id === args?.sessionId)!;
        return snapshot({
          session: current, sessions, busy: true, running_session_id: sessions[2]!.id,
          running_session_ids: [sessions[2]!.id], messages: [userMessage(MESSAGE_ID, 'Request', NOW, current.id)],
        });
      }
      case 'get_home_overview': return { workspace_path: '/work/demo', sessions: [], projects: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions': case 'list_projects':
      case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected command ' + name);
    }
  });
  await act(async () => root.render(createElement(App)));
}

describe('workbench number hints', () => {
  it.each(['side', 'top'])('tracks the exact folded and duplicate shortcut order in %s tabs', async (layout) => {
    await workbench(layout);
    expect(tabRows().map((node) => node.dataset.tabId)).toEqual(['Alpha', 'Gamma', 'Delta', 'Delta2']);
    await act(async () => { composer().focus(); composer().setSelectionRange(1, 5); });
    keyboard('Control', ctrl, 'keydown', composer());
    tick();
    expect(digits()).toBe('1234');
    expect(document.activeElement).toBe(composer());
    expect([composer().value, composer().selectionStart, composer().selectionEnd]).toEqual(['Keep this draft', 1, 5]);
    expect(invoke.mock.calls.some(([name]) => name === 'load_session')).toBe(false);
    await act(async () => { composer().dispatchEvent(new KeyboardEvent('keydown', {
      bubbles: true, cancelable: true, ctrlKey: true, key: '4', code: 'Digit4',
    })); });
    expect(invoke).toHaveBeenCalledWith('load_session', { sessionId: sessions[3]!.id, target: { workspace: '/work/demo', created_at: sessions[3]!.created_at, parent_id: null } });
    expect(tabRows().map((node) => node.dataset.tabId)).toEqual(['Gamma', 'Delta', 'Delta2']);
    expect(tabRows()[2]!.getAttribute('aria-selected')).toBe('true');
    expect(digits()).toBe('123');
    expect(tabRows()[2]!.getAttribute('aria-keyshortcuts')).toBe('Control+3');
    keyboard('Control', {}, 'keyup');
    expect(digits()).toBe('');
    await act(async () => { container.querySelector<HTMLElement>('[aria-label="Tab actions"]')!.click(); });
    keyboard('Control', ctrl);
    tick();
    expect(digits()).toBe('');
    expect(invoke.mock.calls.filter(([name]) => /^(send_prompt|cancel_turn|new_session|delete_session)$/.test(name))).toEqual([]);
  });

  it('numbers recent side rows against the actual folded tab order and skips ambiguous views', async () => {
    await workbench('side');
    const row = (i: number) => container.querySelector<HTMLButtonElement>(
      '.session-row[data-session-id="' + sessions[i]!.id + '"]',
    )!;
    const badge = (i: number) => row(i).querySelector('.session-row-digit')?.textContent;
    expect(row(0).getAttribute('aria-keyshortcuts')).toBe('Control+1');
    expect(row(1).hasAttribute('aria-keyshortcuts')).toBe(false);
    expect(row(2).getAttribute('aria-keyshortcuts')).toBe('Control+2');
    expect(row(3).hasAttribute('aria-keyshortcuts')).toBe(false);
    await act(async () => { composer().focus(); composer().setSelectionRange(1, 5); });
    keyboard('Control', ctrl, 'keydown', composer());
    tick(399);
    expect(container.querySelector('.session-row-digit')).toBeNull();
    tick(1);
    expect([0,1,2,3].map(badge)).toEqual(['1', undefined, '2', undefined]);
    expect(digits()).toBe('1234');
    expect(row(2).querySelector('.session-row-running')).not.toBeNull();
    expect(document.activeElement).toBe(composer());
    expect([composer().value, composer().selectionStart, composer().selectionEnd]).toEqual(['Keep this draft', 1, 5]);
    expect(invoke.mock.calls.some(([name]) => name === 'load_session')).toBe(false);
    keyboard('Control', {}, 'keyup');
    expect(container.querySelector('.session-row-digit')).toBeNull();
  });

  it('withdraws the session numbers when a file tab takes ownership of the digits', async () => {
    await workbench('side');
    keyboard('Control', ctrl);
    tick();
    expect(digits()).toBe('1234');
    const strip = document.createElement('div');
    strip.className = 'dock-file-tabs';
    const button = document.createElement('button');
    button.className = 'dock-file-label';
    strip.append(button);
    container.append(strip);
    act(() => { button.focus(); });
    expect(digits()).toBe('');
    expect(container.querySelector('.session-row-digit')).toBeNull();
    keyboard('Control', ctrl, 'keydown', button);
    tick();
    expect(digits()).toBe('');
    strip.remove();
  });

  it('keeps Inbox free of hidden tab hints', async () => {
    await workbench('inbox');
    keyboard('Control', ctrl);
    tick();
    expect(tabRows()).toEqual([]);
    expect(digits()).toBe('');
  });
});
