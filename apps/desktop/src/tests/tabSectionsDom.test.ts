// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { hideContextMenu } from '../components/ContextMenu';
import { draftStorageKey, saveDrafts } from '../lib/drafts';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';
import { TAB_SECTIONS_KEY, loadTabSections, type TabSection } from '../lib/tabSections';
import { MESSAGE_ID, NOW, session, snapshot, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const sessions = ['Alpha', 'Beta', 'Gamma', 'Delta'].map((title, i) =>
  session({ id: String(i + 1).repeat(8) + '-1111-4111-8111-111111111111', title, updated_at: NOW - i }));
const group: TabSection = {
  id: 'first', name: 'Build', workspace: '/work/demo',
  members: sessions.slice(0, 3).map((s) => s.id), folded: false, recentFolded: false,
};
const node = <T extends HTMLElement = HTMLElement>(query: string) => {
  const found = document.querySelector<T>(query);
  if (!found) throw new Error('Missing ' + query);
  return found;
};
const tab = (name: string) => node('[role=tab][data-tab-id="' + name + '"]');
const recent = (n: number) => node('.session-row[data-session-id="' + sessions[n]!.id + '"]');
const names = () => [...document.querySelectorAll<HTMLElement>('[role=tab][data-tab-id]')]
  .map((element) => element.dataset.tabId);
const item = (id: string) => node('[data-menu-item="' + id + '"]');
const draft = () => node<HTMLTextAreaElement>('textarea').value;
const field = () => node<HTMLInputElement>('.tab-section-dialog input');
const picked = () => document.querySelectorAll('[data-section-selected=true]').length;
const click = (target: HTMLElement, options: MouseEventInit = {}, type = 'click') => act(async () => {
  target.dispatchEvent(new MouseEvent(type, { bubbles: true, cancelable: true, ...options }));
});
const context = (target: HTMLElement) => click(target, { button: 2 }, 'contextmenu');
const key = (target: EventTarget, value: string, options: KeyboardEventInit = {}) => act(async () => {
  target.dispatchEvent(new KeyboardEvent('keydown', { key: value, bubbles: true, cancelable: true, ...options }));
});
const setName = (name: string) => act(async () => {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field(), name);
  field().dispatchEvent(new Event('input', { bubbles: true }));
});
const forbidden = () => invoke.mock.calls.filter(([command]) =>
  ['send_prompt', 'new_session', 'delete_session', 'stop_turn', 'stop_session_turn', 'cancel_turn'].includes(command));
let container: HTMLDivElement;
let root: Root;
let rejectSwitch: boolean;

beforeEach(() => {
  invoke.mockReset();
  rejectSwitch = false;
  localStorage.clear();
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => { hideContextMenu(); root.unmount(); });
  container.remove();
  vi.unstubAllGlobals();
  localStorage.clear();
});

async function mount(options: { top?: boolean; grouped?: boolean; running?: number; duplicate?: boolean } = {}) {
  const running = options.running !== undefined ? sessions[options.running] : undefined;
  const display = (id: string) => snapshot({
    session: sessions.find((s) => s.id === id)!, sessions, busy: !!running,
    running_session_id: running?.id ?? null, running_session_ids: running ? [running.id] : [],
    messages: [userMessage(MESSAGE_ID, 'Keep this thread', NOW, id)],
  });
  const openTabs = sessions.map((s) => ({ id: s.title, sessionId: s.id }));
  if (options.duplicate) openTabs.push({ id: 'Beta2', sessionId: sessions[1]!.id });
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    openTabs, activeTabId: 'Alpha', interfaceLayout: options.top ? 'top' : 'side',
  }));
  if (options.grouped) localStorage.setItem(TAB_SECTIONS_KEY, JSON.stringify([group]));
  saveDrafts({ [draftStorageKey(sessions[0]!.id)]: 'Keep my draft' });
  invoke.mockImplementation(async (command: string, args?: { sessionId: string }) => {
    switch (command) {
      case 'get_session_archives': return {};
      case 'bootstrap': return display(sessions[0]!.id);
      case 'cancel_turn': return true;
      case 'load_session':
      case 'open_session_anywhere':
        if (rejectSwitch) throw new Error('temporarily unavailable');
        return display(args!.sessionId);
      case 'get_home_overview': return { workspace_path: '/work/demo', sessions: [], projects: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'list_empty_sessions':
      case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native command ' + command);
    }
  });
  await act(async () => root.render(createElement(App)));
  expect(tab('Alpha').getAttribute('aria-selected')).toBe('true');
}

describe('desktop section controls', () => {
  it.each([false, true])('groups a keyboard range and keeps the active draft in both layouts (top=%s)', async (top) => {
    await mount({ top });
    await key(tab('Beta'), ' ', { ctrlKey: true });
    await key(tab('Delta'), 'Enter', { shiftKey: true });
    expect(picked()).toBe(3);
    await key(tab('Delta'), 'g', { ctrlKey: true, code: 'KeyG' });
    expect(document.activeElement).toBe(field());
    expect(node('#tab-section-title').textContent).toBe('Organize 3 chats');
    expect(node('#tab-section-project').textContent).toBe('/work/demo');
    await setName('bad\u202ename');
    expect(node('#tab-section-error').textContent).toContain('control');
    await key(field(), 'Enter');
    expect(loadTabSections()).toEqual([]);
    await setName('Drafts');
    await key(field(), 'Enter', { isComposing: true });
    expect(loadTabSections()).toEqual([]);
    await key(field(), 'Enter');
    expect(loadTabSections()[0]).toMatchObject({ name: 'Drafts', members: sessions.slice(1).map((s) => s.id) });
    expect(picked()).toBe(0);
    expect(tab('Beta').getAttribute('aria-description')).toContain('/work/demo');
    await click(node('.is-tabs .tab-section-toggle'));
    expect(names()).toEqual(['Alpha']);
    if (!top) expect(recent(2).getAttribute('data-section-member')).toBeTruthy();
    expect(draft()).toBe('Keep my draft');
    await click(node('.is-tabs .tab-section-toggle'));
    expect(names()).toEqual(['Alpha', 'Beta', 'Gamma', 'Delta']);
    expect(invoke.mock.calls.filter(([cmd]) => cmd === 'load_session')).toEqual([]);
    expect(forbidden()).toEqual([]);
  });

  it('retains active and running tabs while folding Recent independently and skipping hidden shortcuts', async () => {
    await mount({ grouped: true, running: 2 });
    await click(node('.is-tabs .tab-section-toggle'));
    expect(names()).toEqual(['Alpha', 'Gamma', 'Delta']);
    expect(recent(1).dataset.sectionMember).toBe('first');
    await click(node('.is-recent .tab-section-toggle'));
    expect(document.querySelector('.session-row[data-session-id="' + sessions[1]!.id + '"]')).toBeNull();
    expect(recent(0)).toBeTruthy();
    expect(recent(2)).toBeTruthy();
    expect(loadTabSections()[0]).toMatchObject({ folded: true, recentFolded: true });
    await key(window, '2', { ctrlKey: true, code: 'Digit2' });
    expect(invoke).toHaveBeenCalledWith('load_session', { sessionId: sessions[2]!.id, target: { workspace: '/work/demo', created_at: sessions[2]!.created_at, parent_id: null } });
    expect(tab('Gamma').getAttribute('aria-selected')).toBe('true');
    expect(forbidden()).toEqual([]);
  });

  it('groups from Recent without opening a chat and rejects stale writes from another window', async () => {
    await mount();
    await click(recent(1), { ctrlKey: true });
    await click(recent(2), { shiftKey: true });
    expect(picked()).toBe(2);
    await context(recent(1));
    expect(document.querySelector('[data-session-action="delete"]')).toBeNull();
    await click(item('organize'));
    expect(node('#tab-section-title').textContent).toBe('Organize 2 chats');
    await setName('Pending');
    localStorage.setItem(TAB_SECTIONS_KEY, JSON.stringify([group]));
    await key(field(), 'Enter');
    expect(loadTabSections()).toEqual([group]);
    expect(node('.is-tabs .tab-section-toggle').textContent).toContain('Build');
    expect(document.body.textContent).toContain('Sections changed in another window');
    await context(recent(1));
    await click(node('[data-session-action="section"]'));
    await key(field(), 'Escape');
    expect(document.querySelector('.tab-section-dialog')).toBeNull();
    expect(draft()).toBe('Keep my draft');
    expect(forbidden()).toEqual([]);
  });

  it('leaves the group shortcut inactive in a text field, menu, or dialog and clears a focused selection', async () => {
    await mount();
    await click(tab('Beta'), { ctrlKey: true });
    const composer = node('textarea');
    await act(async () => composer.focus());
    await key(composer, 'g', { ctrlKey: true, code: 'KeyG' });
    expect(document.querySelector('.tab-section-dialog')).toBeNull();
    await context(tab('Beta'));
    await key(item('organize'), 'g', { ctrlKey: true, code: 'KeyG' });
    expect(document.querySelector('.tab-section-dialog')).toBeNull();
    await click(node('.section-organize'));
    await setName('Hold');
    await key(field(), '2', { ctrlKey: true, code: 'Digit2' });
    await key(field(), 'w', { ctrlKey: true, altKey: true, code: 'KeyW' });
    expect(field().value).toBe('Hold');
    await key(field(), 'Escape');
    await click(tab('Beta'), { ctrlKey: true });
    await key(tab('Beta'), 'Escape');
    expect(picked()).toBe(0);
    expect(names()).toEqual(['Alpha', 'Beta', 'Gamma', 'Delta']);
    expect(tab('Alpha').getAttribute('aria-selected')).toBe('true');
    expect(draft()).toBe('Keep my draft');
    expect(forbidden()).toEqual([]);
  });

  it('leaves Ctrl+G to Stop while a turn runs but never stops it from a menu', async () => {
    await mount({ running: 0 });
    await click(tab('Beta'), { ctrlKey: true });
    await context(tab('Beta'));
    await key(item('organize'), 'g', { code: 'KeyG', ctrlKey: true });
    expect(forbidden()).toEqual([]);
    await act(async () => tab('Beta').focus());
    await key(tab('Beta'), 'g', { code: 'KeyG', ctrlKey: true });
    expect(document.querySelector('.tab-section-dialog')).toBeNull();
    expect(forbidden().map((call) => call[0])).toEqual(['cancel_turn']);
    expect(tab('Alpha').getAttribute('aria-selected')).toBe('true');
  });

  it('moves a chat into an existing section, then removes just that chat from the section', async () => {
    await mount({ grouped: true });
    await context(tab('Delta'));
    await click(item('organize'));
    const select = node<HTMLSelectElement>('.tab-section-dialog select');
    await act(async () => {
      select.value = 'section:first';
      select.dispatchEvent(new Event('change', { bubbles: true }));
    });
    await click(node('.tab-section-dialog .button-primary'));
    expect(loadTabSections()[0]?.members).toEqual(sessions.map((s) => s.id));
    await context(tab('Beta'));
    await click(item('ungroup'));
    expect(loadTabSections()[0]?.members).toEqual(sessions.filter((_, i) => i !== 1).map((s) => s.id));
    expect(draft()).toBe('Keep my draft');
    expect(forbidden()).toEqual([]);
  });

  it('renames, moves, dissolves and undoes a section without closing its chats or duplicate views', async () => {
    await mount({ grouped: true, duplicate: true });
    expect(names()).toEqual(['Alpha', 'Beta', 'Beta2', 'Gamma', 'Delta']);
    await key(node('.is-tabs .tab-section-toggle'), 'F10', { shiftKey: true });
    await click(item('rename'));
    await setName('Server');
    await key(field(), 'Enter');
    expect(node('.is-recent .tab-section-toggle').textContent).toContain('Server');
    await context(tab('Beta2'));
    await click(item('later'));
    expect(names()).toEqual(['Alpha', 'Gamma', 'Beta', 'Beta2', 'Delta']);
    await context(node('.tab-section-heading.is-tabs'));
    await click(item('remove'));
    expect(loadTabSections()).toEqual([]);
    const undo = [...document.querySelectorAll('button')].find((button) => button.textContent === 'Undo');
    expect(undo).toBeTruthy();
    await click(undo!);
    expect(loadTabSections()[0]?.name).toBe('Server');
    expect(names()).toEqual(['Alpha', 'Gamma', 'Beta', 'Beta2', 'Delta']);
    expect(draft()).toBe('Keep my draft');
    expect(forbidden()).toEqual([]);
  });

  it('closes highlighted tabs only after a successful switch, keeping the draft and membership on reopen', async () => {
    await mount({ grouped: true, duplicate: true });
    for (const fail of [true, false]) {
      rejectSwitch = fail;
      await click(tab('Beta'), { shiftKey: true });
      expect(picked()).toBe(3);
      await context(tab('Beta2'));
      expect(document.querySelector('[data-menu-item="tab-close-all"]')).toBeNull();
      await click(item('close-selected'));
      if (fail) {
        expect(names()).toEqual(['Alpha', 'Beta', 'Beta2', 'Gamma', 'Delta']);
        expect(tab('Alpha').getAttribute('aria-selected')).toBe('true');
        expect(draft()).toBe('Keep my draft');
      }
    }
    expect(names()).toEqual(['Gamma', 'Delta']);
    expect(recent(1).dataset.sectionMember).toBe('first');
    await key(window, 't', { code: 'KeyT', ctrlKey: true, shiftKey: true });
    expect(tab('Alpha').getAttribute('aria-selected')).toBe('true');
    expect(tab('Alpha').dataset.sectionMember).toBe('first');
    expect(draft()).toBe('Keep my draft');
    expect(forbidden()).toEqual([]);
  });
});

// Give jsdom deterministic geometry that follows the actual rendered order.
function placeTabs() {
  const strip = tab('Alpha').parentElement!;
  const width = strip.children.length * 100;
  strip.getBoundingClientRect = () => new DOMRect(0, 0, width, 28);
  for (const child of Array.from(strip.children)) {
    child.getBoundingClientRect = () =>
      new DOMRect(Array.from(strip.children).indexOf(child) * 100 - strip.scrollLeft, 0, 100, 28);
  }
  return strip;
}

function pointer(target: EventTarget, type: string, x: number, y = 12, options: PointerEventInit = {}) {
  return act(async () => {
    const event = new MouseEvent(type, { bubbles: true, cancelable: true, clientX: x, clientY: y,
      buttons: type === 'pointerup' ? 0 : 1, ...options });
    Object.assign(event, { pointerId: options.pointerId ?? 1, isPrimary: true, pointerType: options.pointerType ?? 'mouse' });
    target.dispatchEvent(event);
  });
}

const marker = () => document.querySelector<HTMLElement>('[data-tab-drop]');
const storedTabs = () => JSON.parse(localStorage.getItem(PREFS_STORAGE_KEY)!).openTabs.map((t: { id: string }) => t.id);
function stableChat() {
  expect(tab('Alpha').getAttribute('aria-selected')).toBe('true');
  expect(draft()).toBe('Keep my draft');
  expect(forbidden()).toEqual([]);
  expect(invoke.mock.calls.filter(([command]) => ['load_session', 'open_session_anywhere'].includes(command))).toEqual([]);
}

describe('tab movement in the workbench', () => {
  it.each([false, true])('moves only the grabbed running duplicate without a click or focus change (top=%s)', async (top) => {
    await mount({ top, duplicate: true, running: 1 });
    const strip = placeTabs();
    const input = node<HTMLTextAreaElement>('textarea');
    await act(async () => { input.focus(); input.setSelectionRange(2, 5); });
    const original = names();
    await pointer(tab('Beta2'), 'pointerdown', 435);
    await pointer(strip, 'pointermove', 437);
    expect(strip.hasAttribute('data-tab-dragging')).toBe(false);
    await pointer(strip, 'pointermove', 215);
    expect(marker()).toBe(tab('Gamma'));
    expect(marker()?.dataset.tabDrop).toBe('before');
    expect(names()).toEqual(original);
    expect(storedTabs()).toEqual(original);
    expect(document.querySelector('[role=tooltip]')).toBeNull();
    await pointer(strip, 'pointerup', 215);
    await click(tab('Beta2'), { detail: 1 });
    expect(marker()).toBeNull();
    expect(names()).toEqual(['Alpha', 'Beta', 'Beta2', 'Gamma', 'Delta']);
    expect(storedTabs()).toEqual(names());
    expect(tab('Beta2').dataset.busy).toBe('true');
    expect(document.activeElement).toBe(input);
    expect([input.selectionStart, input.selectionEnd]).toEqual([2, 5]);
    stableChat();
  });

  it.each([false, true])('updates the destination under a stationary pointer after horizontal scrolling (top=%s)', async top => {
    await mount({ top });
    const strip = placeTabs();
    strip.getBoundingClientRect = () => new DOMRect(0, 0, 250, 28);
    if (top) {
      await click(tab('Gamma'), { ctrlKey: true });
      await click(tab('Alpha'), { ctrlKey: true });
    }
    const before = names();
    const scroll = (left: number) => act(async () => {
      strip.scrollLeft = left;
      strip.dispatchEvent(new Event('scroll'));
    });
    await pointer(tab('Alpha'), 'pointerdown', 20);
    await scroll(3);
    expect(strip.hasAttribute('data-tab-dragging')).toBe(false);
    await pointer(strip, 'pointermove', 175);
    expect(marker()).toBe(tab('Beta'));
    expect(marker()?.dataset.tabDrop).toBe('after');
    await scroll(150);
    expect(marker()).toBe(tab('Delta'));
    expect(marker()?.dataset.tabDrop).toBe('before');
    expect(document.querySelectorAll('[data-tab-moving]')).toHaveLength(top ? 2 : 1);
    expect(storedTabs()).toEqual(before);
    await pointer(strip, 'pointerup', 175);
    expect(names()).toEqual(top ? ['Beta', 'Alpha', 'Gamma', 'Delta'] : ['Beta', 'Gamma', 'Alpha', 'Delta']);
    expect(storedTabs()).toEqual(names());
    await scroll(0);
    expect(marker()).toBeNull();
    stableChat();
  });

  it('drops stale feedback after a scroll back over the source and ignores scroll after cancellation', async () => {
    await mount();
    const strip = placeTabs();
    const before = names();
    await pointer(tab('Gamma'), 'pointerdown', 235);
    await pointer(strip, 'pointermove', 115);
    expect(marker()).toBe(tab('Beta'));
    await act(async () => {
      strip.scrollLeft = 120;
      strip.dispatchEvent(new Event('scroll'));
    });
    expect(marker()).toBeNull();
    expect(strip.dataset.tabDragging).toBe('none');
    await act(async () => { document.dispatchEvent(new Event('visibilitychange')); });
    await act(async () => {
      strip.scrollLeft = 0;
      strip.dispatchEvent(new Event('scroll'));
    });
    expect(strip.hasAttribute('data-tab-dragging')).toBe(false);
    expect(marker()).toBeNull();
    await pointer(strip, 'pointerup', 115);
    expect(storedTabs()).toEqual(before);
    stableChat();
  });

  it('clears a destination after a resize and disconnects the observer on Escape', async () => {
    await mount();
    const strip = placeTabs();
    const before = names();
    let resize!: () => void;
    const observe = vi.fn(), disconnect = vi.fn();
    vi.stubGlobal('ResizeObserver', class {
      constructor(callback: () => void) { resize = callback; }
      observe = observe;
      disconnect = disconnect;
    });
    await pointer(tab('Alpha'), 'pointerdown', 35);
    expect(observe).not.toHaveBeenCalled();
    await pointer(strip, 'pointermove', 270);
    expect(observe).toHaveBeenCalledWith(strip);
    expect(marker()).toBe(tab('Gamma'));
    strip.getBoundingClientRect = () => new DOMRect(0, 0, 160, 28);
    act(resize);
    expect(marker()).toBeNull();
    await key(window, 'Escape');
    expect(disconnect).toHaveBeenCalledOnce();
    placeTabs();
    act(resize);
    expect(strip.hasAttribute('data-tab-dragging')).toBe(false);
    await pointer(strip, 'pointerup', 270);
    expect(storedTabs()).toEqual(before);
    stableChat();
  });

  it('moves a noncontiguous selection together and supports the keyboard menu in both directions', async () => {
    await mount();
    const strip = placeTabs();
    await click(tab('Delta'), { ctrlKey: true });
    await click(tab('Beta'), { ctrlKey: true });
    await pointer(tab('Delta'), 'pointerdown', 325);
    await pointer(strip, 'pointermove', 10);
    expect(document.querySelectorAll('[data-tab-moving]').length).toBe(2);
    await pointer(strip, 'pointerup', 10);
    expect(names()).toEqual(['Beta', 'Delta', 'Alpha', 'Gamma']);
    expect(picked()).toBe(2);
    await key(tab('Delta'), 'F10', { shiftKey: true });
    expect(item('move-tab-left').matches(':disabled')).toBe(true);
    expect(item('move-tab-right').textContent).toContain('Move selected tabs right');
    await click(item('move-tab-right'));
    expect(names()).toEqual(['Alpha', 'Beta', 'Delta', 'Gamma']);
    await key(tab('Delta'), 'Escape');
    await key(tab('Gamma'), 'ContextMenu');
    await click(item('move-tab-left'));
    expect(names()).toEqual(['Alpha', 'Beta', 'Gamma', 'Delta']);
    expect(storedTabs()).toEqual(names());
    stableChat();
  });

  it.each(['escape', 'blur', 'outside', 'pointercancel', 'lostpointercapture', 'sections'])(
    'cancels on %s without leaking the trailing click or stealing Escape from the next action', async (kind) => {
      await mount({ running: 0 });
      const strip = placeTabs();
      const before = names();
      await pointer(tab('Beta'), 'pointerdown', 135);
      await pointer(strip, 'pointermove', 370);
      expect(marker()).toBe(tab('Delta'));
      await pointer(strip, 'pointerup', 370, 12, { pointerId: 99 });
      expect(marker()).toBe(tab('Delta'));
      if (kind === 'escape') await key(window, 'Escape');
      else if (kind === 'blur') await act(async () => { window.dispatchEvent(new Event('blur')); });
      else if (kind === 'sections') {
        await act(async () => {
          localStorage.setItem(TAB_SECTIONS_KEY, JSON.stringify([group]));
          window.dispatchEvent(new StorageEvent('storage', { key: TAB_SECTIONS_KEY }));
        });
      } else if (kind === 'outside') await pointer(strip, 'pointerup', 370, 120);
      else await pointer(strip, kind, 370);
      expect(marker()).toBeNull();
      await pointer(strip, 'pointerup', 370);
      await click(tab('Beta'), { detail: 1 });
      expect(names()).toEqual(before);
      stableChat();
    });

  it('leaves named section order to the section menu', async () => {
    await mount({ grouped: true });
    const strip = placeTabs();
    const before = names();
    await pointer(tab('Beta'), 'pointerdown', 220);
    await pointer(strip, 'pointermove', 430);
    expect(marker()).toBeNull();
    await pointer(strip, 'pointerup', 430);
    await click(tab('Beta'), { detail: 1 });
    expect(names()).toEqual(before);
    await context(tab('Beta'));
    expect(document.querySelector('[data-menu-item=move-tab-left]')).toBeNull();
    expect(item('later').textContent).toContain('Move later in section');
    stableChat();
  });

  it('leaves pin boundaries, touch scroll, modified clicks and close controls intact', async () => {
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ pinned: [sessions[2]!.id] }));
    await mount();
    const strip = placeTabs();
    expect(tab('Gamma').dataset.pinned).toBe('true');
    for (const source of ['Alpha', 'Gamma']) {
      await pointer(tab(source), 'pointerdown', source === 'Alpha' ? 20 : 220);
      await pointer(strip, 'pointermove', 380);
      expect(marker()).toBeNull();
      await pointer(strip, 'pointerup', 380);
    }
    await context(tab('Gamma'));
    expect(document.querySelector('[data-menu-item=move-tab-left]')).toBeNull();
    await key(item('tab-duplicate'), 'Escape');
    for (const options of [{ ctrlKey: true }, { shiftKey: true }, { pointerType: 'touch' }, { button: 1 }]) {
      await pointer(tab('Alpha'), 'pointerdown', 20, 12, options);
      await pointer(strip, 'pointermove', 180);
      expect(strip.hasAttribute('data-tab-dragging')).toBe(false);
      await pointer(strip, 'pointerup', 180);
    }
    const close = tab('Beta').querySelector('button')!;
    await pointer(close, 'pointerdown', 192);
    await pointer(strip, 'pointermove', 20);
    expect(strip.hasAttribute('data-tab-dragging')).toBe(false);
    await pointer(close, 'pointerup', 192);
    await click(close, { detail: 1 });
    expect(names()).toEqual(['Alpha', 'Gamma', 'Delta']);
    stableChat();
  });

  it('releases capture on unmount and ignores a late release', async () => {
    await mount();
    const strip = placeTabs();
    const before = names();
    const capture = vi.fn();
    const release = vi.fn();
    strip.setPointerCapture = capture;
    strip.hasPointerCapture = () => true;
    strip.releasePointerCapture = release;
    await pointer(tab('Beta'), 'pointerdown', 135);
    await pointer(strip, 'pointermove', 370);
    expect(capture).toHaveBeenCalledWith(1);
    await act(async () => root.render(null));
    expect(release).toHaveBeenCalledWith(1);
    await pointer(window, 'pointerup', 370);
    expect(release).toHaveBeenCalledTimes(1);
    expect(storedTabs()).toEqual(before);
  });

  it('keeps the original order and warns if persistence fails', async () => {
    await mount();
    const strip = placeTabs();
    const before = names();
    const save = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new Error('Unavailable'); });
    try {
      await pointer(tab('Beta'), 'pointerdown', 135);
      await pointer(strip, 'pointermove', 370);
      await pointer(strip, 'pointerup', 370);
    } finally { save.mockRestore(); }
    expect(names()).toEqual(before);
    expect(storedTabs()).toEqual(before);
    expect(document.body.textContent).toContain('Could not save the tab order');
    stableChat();
  });
});

describe('undo and redo tab section changes', () => {
  const scrollIntoView = Element.prototype.scrollIntoView;
  beforeEach(() => { Element.prototype.scrollIntoView = vi.fn(); });
  afterEach(() => { Element.prototype.scrollIntoView = scrollIntoView; });
  async function chord(anchor: HTMLElement, options: KeyboardEventInit = {}) {
    const event = new KeyboardEvent('keydown', {
      key: 'z', code: 'KeyZ', ctrlKey: true, bubbles: true, cancelable: true, ...options,
    });
    await act(async () => {
      anchor.focus();
      anchor.dispatchEvent(event);
    });
    return event.defaultPrevented;
  }

  async function reorder() {
    await context(tab('Beta'));
    await click(item('later'));
    expect(loadTabSections()[0]?.members).toEqual([sessions[0]!.id, sessions[2]!.id, sessions[1]!.id]);
  }

  async function command(label: string) {
    await key(window, 'k', { code: 'KeyK', ctrlKey: true, shiftKey: true });
    const query = node<HTMLInputElement>('.palette-search-input');
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(query, label);
      query.dispatchEvent(new Event('input', { bubbles: true }));
    });
    return node('.palette-command-row[aria-label="' + label + '"]');
  }

  it('keeps a newer saved section order when reopening a closed member', async () => {
    await mount({ grouped: true });
    await click(tab('Gamma'), { button: 1 }, 'auxclick');
    expect(names()).toEqual(['Alpha', 'Beta', 'Delta']);
    await reorder();
    const moved = loadTabSections();
    await key(window, 't', { code: 'KeyT', ctrlKey: true, shiftKey: true });
    expect(names()).toEqual(['Alpha', 'Gamma', 'Beta', 'Delta']);
    expect(tab('Gamma').getAttribute('aria-selected')).toBe('true');
    expect(loadTabSections()).toEqual(moved);
    expect(forbidden()).toEqual([]);
  });

  it.each([false, true])('routes undo from focused tabs and redo from the section menu (top=%s)', async (top) => {
    await mount({ grouped: true, top, duplicate: true, running: 2 });
    const before = names();
    await reorder();
    const moved = names();
    expect(await chord(tab('Beta2'))).toBe(true);
    expect(names()).toEqual(before);
    expect(loadTabSections()).toEqual([group]);
    expect(document.activeElement).toBe(tab('Beta2'));
    await context(node('.tab-section-heading.is-tabs'));
    await click(item('redo-tab-section'));
    expect(names()).toEqual(moved);
    expect(tab('Alpha').getAttribute('aria-selected')).toBe('true');
    expect(draft()).toBe('Keep my draft');
    expect(forbidden()).toEqual([]);
  });

  it('never steals editor, composition or menu undo and refuses an active multi-selection', async () => {
    await mount({ grouped: true });
    await reorder();
    const before = names();
    expect(await chord(node('textarea'))).toBe(false);
    expect(await chord(tab('Beta'), { isComposing: true })).toBe(false);
    expect(await chord(tab('Beta'), { altKey: true })).toBe(false);
    await context(tab('Beta'));
    expect(await chord(item('organize'))).toBe(false);
    expect(names()).toEqual(before);
    // An unmatched modifier chord dismisses the native-style menu.
    await context(tab('Beta'));
    await click(item('organize'));
    expect(await chord(field())).toBe(false);
    await key(field(), 'Escape');
    await click(tab('Beta'), { ctrlKey: true });
    await click(tab('Gamma'), { ctrlKey: true });
    expect(picked()).toBe(2);
    expect(await chord(tab('Gamma'))).toBe(false);
    expect(names()).toEqual(before);
    await key(tab('Gamma'), 'Escape');
    expect(await chord(recent(1))).toBe(true);
    expect(loadTabSections()).toEqual([group]);
    expect(await chord(node('.is-tabs .tab-section-toggle'), { shiftKey: true })).toBe(true);
    expect(names()).toEqual(before);
    expect(forbidden()).toEqual([]);
  });

  it('round-trips creation through the command palette with a duplicate view closed after grouping', async () => {
    await mount({ duplicate: true });
    await click(tab('Alpha'), { ctrlKey: true });
    await click(tab('Gamma'), { ctrlKey: true });
    await click(node('.section-organize'));
    await setName('Two chats');
    await key(field(), 'Enter');
    const grouped = loadTabSections();
    expect(names()).toEqual(['Alpha', 'Gamma', 'Beta', 'Delta', 'Beta2']);
    await click(tab('Beta2'), { button: 1 }, 'auxclick');
    expect(names()).toEqual(['Alpha', 'Gamma', 'Beta', 'Delta']);
    const undo = await command('Undo tab section change');
    expect(undo.getAttribute('aria-disabled')).toBeNull();
    await click(undo);
    expect(loadTabSections()).toEqual([]);
    expect(names()).toEqual(['Alpha', 'Beta', 'Gamma', 'Delta']);
    await click(await command('Redo tab section change'));
    expect(loadTabSections()).toEqual(grouped);
    expect(names()).toEqual(['Alpha', 'Gamma', 'Beta', 'Delta']);
    expect(draft()).toBe('Keep my draft');
    expect(forbidden()).toEqual([]);
  });

  it('consumes a removal once, dismisses the matching toast and invalidates stale external edits', async () => {
    await mount({ grouped: true });
    await context(node('.tab-section-heading.is-tabs'));
    await click(item('remove'));
    expect(loadTabSections()).toEqual([]);
    const undoToast = () => [...document.querySelectorAll('button')].some((button) => button.textContent === 'Undo');
    expect(undoToast()).toBe(true);
    expect(await chord(tab('Alpha'))).toBe(true);
    expect(undoToast()).toBe(false);
    expect(loadTabSections()).toEqual([group]);
    await context(tab('Beta'));
    const stale = item('redo-tab-section');
    const latest = { ...group, name: 'Edited in another window' };
    localStorage.setItem(TAB_SECTIONS_KEY, JSON.stringify([latest]));
    await click(stale);
    expect(loadTabSections()).toEqual([latest]);
    expect(node('.is-tabs .tab-section-toggle').textContent).toContain(latest.name);
    expect(await chord(tab('Alpha'), { shiftKey: true })).toBe(false);
    expect(forbidden()).toEqual([]);
  });

  it('does not consume the entry on a failed write and retries with current focus', async () => {
    await mount({ grouped: true });
    await reorder();
    const moved = names();
    const save = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new Error('Unavailable'); });
    try { expect(await chord(tab('Gamma'))).toBe(true); }
    finally { save.mockRestore(); }
    expect(names()).toEqual(moved);
    expect(document.body.textContent).toContain('Could not save tab sections');
    expect(await chord(tab('Gamma'))).toBe(true);
    expect(loadTabSections()).toEqual([group]);
    expect(forbidden()).toEqual([]);
  });
});
