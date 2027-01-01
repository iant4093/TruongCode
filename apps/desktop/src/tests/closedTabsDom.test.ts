// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { loadPreferences, PREFS_STORAGE_KEY } from '../lib/preferences';
import { draftStorageKey, loadDrafts, saveDrafts } from '../lib/drafts';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';
import { CLOSED_TABS_KEY, CLOSED_TAB_AGE, loadClosedTabs } from '../lib/closedTabHistory';
import { NOW, session, snapshot, userMessage, MESSAGE_ID } from './fixtures';

const bridge = vi.hoisted(() => ({
  invoke: async (_name: string, _args?: unknown): Promise<unknown> => undefined,
  open: vi.fn(),
  agent: null as ((event: { payload: unknown }) => void) | null,
  events: new Map<string, (event: { payload: unknown }) => void>(),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: (name: string, args?: unknown) => bridge.invoke(name, args) }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof bridge.agent) => {
    if (name === 'agent-event') bridge.agent = receive;
    if (receive) bridge.events.set(name, receive);
    return () => {
      if (bridge.agent === receive) bridge.agent = null;
      if (bridge.events.get(name) === receive) bridge.events.delete(name);
    };
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const main = session({ title: 'Current conversation' });
const other = session({ id: '10000000-1000-4000-8000-100000000002', title: 'Other project work' });
const local = session({ id: '10000000-1000-4000-8000-100000000003', title: 'Local changes' });
const worker = session({ id: '10000000-1000-4000-8000-100000000004', parent_id: main.id, title: 'Worker detail' });
const hidden = session({ id: '10000000-1000-4000-8000-100000000005', title: 'Hidden' });
const recent = session({ id: '10000000-1000-4000-8000-100000000006', title: 'Older work' });
const archived = session({ id: '10000000-1000-4000-8000-100000000007', title: 'Archived' });
const workspace = '/work/demo';
const remote = '/private/classified/workspace-two';
const displayed = (id: string) => {
  const sessions = id === other.id ? [other] : [main, local, hidden, archived, worker, recent];
  return snapshot({
    workspace_path: id === other.id ? remote : workspace,
    session: sessions.find((row) => row.id === id), sessions,
  });
};
const originalScroll = Element.prototype.scrollIntoView;
let root: Root;
let container: HTMLDivElement;
let requests: string[];

beforeEach(() => {
  requests = [];
  Element.prototype.scrollIntoView = vi.fn();
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  localStorage.clear();
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ hidden: [hidden.id], archived: [archived.id] }));
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    openTabs: [
      { id: 'local-1', sessionId: local.id }, { id: 'local-2', sessionId: local.id },
      { id: 'other', sessionId: other.id }, { id: 'worker', sessionId: worker.id },
      { id: 'root', sessionId: main.id },
    ],
    activeTabId: 'root',
  }));
  bridge.open.mockReset().mockImplementation(displayed);
  bridge.invoke = async (name, args) => {
    requests.push(name);
    switch (name) {
      case 'get_session_archives': return {};
      case 'bootstrap': return displayed(main.id);
      case 'open_session_anywhere': return bridge.open((args as { sessionId: string }).sessionId);
      case 'get_home_overview': return {
        workspace_path: workspace, projects: [],
        sessions: [{ ...other, workspace_path: remote }, { ...main, workspace_path: workspace }],
      };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected fixture request');
    }
  };
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});
afterEach(() => {
  act(() => root.unmount());
  expect(requests).not.toContain('send_prompt');
  expect(requests).not.toContain('new_session');
  expect(requests).not.toContain('search_workspace_files');
  container.remove();
  Element.prototype.scrollIntoView = originalScroll;
  localStorage.clear();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const mount = () => act(async () => root.render(createElement(App)));
const get = (css: string) => container.querySelector<HTMLElement>(css)!;
const panel = () => get('.palette-panel');
const query = () => get('.palette-search-input');
const tab = (id: string) => get('[role=tab][data-tab-id="' + id + '"]');
const closed = () => [...container.querySelectorAll<HTMLElement>('.palette-closed-row')];
const control = { ctrlKey: true, code: 'KeyH' };
const click = (target: HTMLElement) => act(async () => target.click());
const history = () => key('h', window, control);
const close = (id: string) => act(async () => {
  tab(id).dispatchEvent(new MouseEvent('auxclick', { bubbles: true, button: 1 }));
});
async function key(key: string, target: EventTarget = window, extra: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...extra });
  await act(async () => { target.dispatchEvent(event); });
  return event;
}
async function type(field: HTMLElement, text: string) {
  const prototype = field instanceof HTMLInputElement ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype;
  await act(async () => {
    Object.getOwnPropertyDescriptor(prototype, 'value')!.set!.call(field, text);
    field.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

it('keeps duplicate identity and restores only the selected record using arrow keys and Enter', async () => {
  await mount();
  await close('local-1');
  await close('local-2');
  await close('worker');
  await history();
  expect(panel().getAttribute('aria-label')).toBe('Recently closed tabs');
  expect(document.activeElement === query()).toBe(true);
  expect(query().getAttribute('aria-controls')).toBe(get('.palette-panel [role=listbox]').id);
  expect(closed()).toHaveLength(2);
  expect(closed()[0]?.getAttribute('aria-description')).toContain('Closed tab 1');
  expect(query().getAttribute('aria-activedescendant')).toBe(closed()[0]?.id);
  expect(panel().textContent).not.toMatch(/Hidden|Archived|Worker detail|Other project work/);
  await type(query(), 'LOCAL CHANGES');
  await key('ArrowDown', query());
  expect(query().getAttribute('aria-activedescendant')).toBe(closed()[1]?.id);
  await key('Enter', query(), { repeat: true });
  expect(bridge.open).not.toHaveBeenCalled();
  await key('Enter', query());
  expect(bridge.open).toHaveBeenCalledExactlyOnceWith(local.id);
  expect(tab('local-1').getAttribute('aria-selected')).toBe('true');
  expect(tab('local-2')).toBeNull();
  await history();
  expect(closed()).toHaveLength(1);
  await click(closed()[0]!);
  expect(tab('local-2').getAttribute('aria-selected')).toBe('true');
  expect(tab('local-1')).not.toBeNull();
  expect(bridge.open).toHaveBeenCalledTimes(1);
});

it('preserves a cross-project retry and the current draft without exposing the workspace path', async () => {
  await mount();
  await type(get('.composer-input'), 'Keep my draft');
  await close('other');
  await history();
  await type(query(), 'workspace-two');
  expect(closed()[0]?.textContent).toContain('Other project work');
  expect(panel().outerHTML).not.toContain('/private/classified');
  bridge.open.mockRejectedValueOnce(new Error('unavailable'));
  await click(closed()[0]!);
  expect(tab('root').getAttribute('aria-selected')).toBe('true');
  expect(tab('other')).toBeNull();
  expect((get('.composer-input') as HTMLTextAreaElement).value).toBe('Keep my draft');
  await history();
  await key('Enter', query());
  expect(bridge.open.mock.calls).toEqual([[other.id], [other.id]]);
  expect(tab('other').getAttribute('aria-selected')).toBe('true');
  expect(loadDrafts()[draftStorageKey(main.id)]).toBe('Keep my draft');
  expect((get('.composer-input') as HTMLTextAreaElement).value).toBe('');
});

it('reaches recent chats from the command palette, with no simultaneous file search', async () => {
  await mount();
  await key('k', window, { ctrlKey: true, code: 'KeyK' });
  await type(query(), '>tab.closedSearch');
  await key('Enter', query());
  expect(panel().getAttribute('aria-label')).toBe('Recently closed tabs');
  expect(closed()).toHaveLength(0);
  expect(get('.palette-recent-row').textContent).toContain('Older work');
  await click(get('.palette-recent-row'));
  expect(bridge.open).toHaveBeenCalledExactlyOnceWith(recent.id);
});

it('respects text editing, terminal ownership, repeat and cancellation on New session', async () => {
  await mount();
  expect((await key('h', get('.composer-input'), control)).defaultPrevented).toBe(false);
  const terminal = document.createElement('div');
  terminal.className = 'terminal-panel';
  container.appendChild(terminal);
  await key('h', terminal, control);
  terminal.remove();
  await key('h', window, { ...control, repeat: true });
  await key('h', window, { ...control, isComposing: true });
  expect(panel()).toBeNull();
  const plus = get('.new-session-item');
  await act(async () => { plus.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })); });
  expect(panel().getAttribute('aria-label')).toBe('Recently closed tabs');
  const frames: FrameRequestCallback[] = [];
  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => frames.push(callback));
  await key('Escape', query());
  await act(async () => { frames.splice(0).forEach((frame) => frame(100)); });
  expect(panel()).toBeNull();
  expect(document.activeElement === plus).toBe(true);
  expect(bridge.open).not.toHaveBeenCalled();
});

it('blocks switching away with local-only files while leaving the prompt intact', async () => {
  await mount();
  await close('other');
  const field = get('.composer-input');
  await type(field, 'Inspect later');
  const bytes = '%PDF-1.4\n%%EOF';
  vi.stubGlobal('FileReader', class {
    result = 'data:application/pdf;base64,' + btoa(bytes);
    onload?: () => void;
    readAsDataURL() { queueMicrotask(() => this.onload?.()); }
  });
  await act(async () => {
    const event = new Event('paste', { bubbles: true, cancelable: true });
    const file = new File([bytes], 'fixture.pdf', { type: 'application/pdf' });
    Object.defineProperty(event, 'clipboardData', { value: { files: [file] } });
    field.dispatchEvent(event);
  });
  expect(get('.composer-attachment')).not.toBeNull();
  await history();
  expect(closed()[0]?.getAttribute('aria-disabled')).toBe('true');
  expect(closed()[0]?.textContent).toContain('staged context');
  await click(closed()[0]!);
  await key('Enter', query());
  await key('Escape', query());
  expect(bridge.open).not.toHaveBeenCalled();
  expect((field as HTMLTextAreaElement).value).toBe('Inspect later');
  expect(get('.composer-attachment')).not.toBeNull();
});

const reopen = () => key('t', window, { ctrlKey: true, shiftKey: true, code: 'KeyT' });

const slots = () => loadPreferences().openTabs.map(tab => tab.id);

it.each(['side', 'top'])('restores duplicate positions after Close others in the %s layout', async interfaceLayout => {
  const openTabs = [main, local, main, recent].map((row, i) => ({ id: 'v' + i, sessionId: row.id }));
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ openTabs, activeTabId: 'v0', interfaceLayout }));
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ pinned: [local.id] }));
  await mount();
  await act(async () => {
    tab('v0').dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
  });
  await click(document.querySelector<HTMLElement>('[data-menu-item="tab-close-others"]')!);
  expect(slots()).toEqual(['v0']);
  await reopen();
  expect(slots()).toEqual(['v0', 'v3']);
  await reopen();
  expect(slots()).toEqual(['v0', 'v2', 'v3']);
  expect(loadPreferences().activeTabId).toBe('v2');
  await reopen();
  expect(slots()).toEqual(['v0', 'v1', 'v2', 'v3']);
  expect(loadPreferences().activeTabId).toBe('v1');
  expect(JSON.parse(localStorage.getItem(SESSION_STATE_STORAGE_KEY)!).pinned).toEqual([local.id]);
  expect(bridge.open.mock.calls.map(([id]) => id)).toEqual([recent.id, main.id, local.id]);
});

it('does not bring obsolete neighbors back when the destination no longer lists them', async () => {
  await mount();
  await close('other');
  await reopen();
  expect(slots()).toEqual(['other', 'root']);
  expect(bridge.open).toHaveBeenCalledExactlyOnceWith(other.id);
});

it('appends an explicit Recently closed choice while the shortcut recovers the original cross-project slot', async () => {
  const invoke = bridge.invoke;
  bridge.invoke = async (name, args) => {
    if (name !== 'get_home_overview') return invoke(name, args);
    // The foreign board lists only its own project. The original project’s
    // other live views must also be known to the existing stale-tab check.
    return { workspace_path: workspace, projects: [], sessions: [
      { ...other, workspace_path: remote }, ...[local, worker, main].map(row => ({ ...row, workspace_path: workspace })),
    ] };
  };
  await mount();
  await close('other');
  await reopen();
  expect(slots()).toEqual(['local-1', 'local-2', 'other', 'worker', 'root']);
  expect(bridge.open).toHaveBeenCalledExactlyOnceWith(other.id);
  await close('local-1');
  await history();
  await click(closed()[0]!);
  expect(slots()).toEqual(['local-2', 'other', 'worker', 'root', 'local-1']);
  expect(loadPreferences().activeTabId).toBe('local-1');
});

it.each(['archived', 'empty'])('skips a newly %s live chat until the next confirmed restore', async change => {
  const call = bridge.invoke;
  let excluded = false;
  bridge.invoke = async (name, args) => {
    if (name === 'get_session_archives') return { [local.id]: change === 'archived' && excluded };
    if (name === 'list_empty_sessions') return change === 'empty' && excluded ? [local.id] : [];
    return call(name, args);
  };
  await mount();
  await close('local-1');
  await close('local-2');
  excluded = true;
  await history();
  expect(closed()).toHaveLength(0);
  await key('Escape', query());
  await reopen();
  expect(bridge.open).not.toHaveBeenCalled();
  expect(tab('root').getAttribute('aria-selected')).toBe('true');
  excluded = false;
  await history();
  expect(closed()).toHaveLength(2);
  await key('Escape', query());
  await reopen();
  expect(tab('local-2').getAttribute('aria-selected')).toBe('true');
  await reopen();
  expect(tab('local-1').getAttribute('aria-selected')).toBe('true');
  expect(bridge.open).toHaveBeenCalledExactlyOnceWith(local.id);
});

it.each(['hidden', 'archived'])('rechecks a newly %s chat before reopening the focused history item', async flag => {
  await mount();
  await close('local-1');
  await history();
  expect(closed()).toHaveLength(1);
  const stored = localStorage.getItem(SESSION_STATE_STORAGE_KEY)!;
  const next = JSON.parse(stored);
  next[flag] = [...(next[flag] ?? []), local.id];
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify(next));
  await key('Enter', query());
  if (query()) await key('Escape', query());
  await reopen();
  expect(bridge.open).not.toHaveBeenCalled();
  expect(tab('root').getAttribute('aria-selected')).toBe('true');
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, stored);
  await reopen();
  expect(tab('local-1').getAttribute('aria-selected')).toBe('true');
});

it('retains the draft and closed view if archiving wins a pending history open', async () => {
  await mount();
  await type(get('.composer-input'), 'Private draft');
  await close('local-1');
  let finish!: (reply: ReturnType<typeof displayed>) => void;
  bridge.open.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await reopen();
  expect(bridge.open).toHaveBeenCalledExactlyOnceWith(local.id);
  const stored = localStorage.getItem(SESSION_STATE_STORAGE_KEY)!;
  const next = JSON.parse(stored);
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ ...next, archived: [...next.archived, local.id] }));
  await act(async () => finish(displayed(local.id)));
  expect(bridge.open.mock.calls).toEqual([[local.id], [main.id]]);
  expect(tab('root').getAttribute('aria-selected')).toBe('true');
  expect(tab('local-1')).toBeNull();
  expect((get('.composer-input') as HTMLTextAreaElement).value).toBe('Private draft');
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, stored);
  await reopen();
  expect(tab('local-1').getAttribute('aria-selected')).toBe('true');
});

function changeVisibility(key: 'archived' | 'hidden', ...ids: string[]) {
  const state = JSON.parse(localStorage.getItem(SESSION_STATE_STORAGE_KEY)!);
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ ...state, [key]: [...state[key], ...ids] }));
  window.dispatchEvent(new StorageEvent('storage', { key: SESSION_STATE_STORAGE_KEY }));
}

function holdSwitch(id: string) {
  const opens: unknown[] = [];
  const call = bridge.invoke;
  let native = main.id;
  let resolve!: (snapshot: ReturnType<typeof displayed>) => void;
  bridge.open.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  bridge.invoke = async (name, args) => {
    if (name !== 'open_session_anywhere') return call(name, args);
    opens.push(args);
    const result = await call(name, args) as ReturnType<typeof displayed>;
    native = result.session!.id;
    return result;
  };
  return {
    opens, active: () => native,
    finish: (snapshot = displayed(id)) => act(async () => resolve(snapshot)),
  };
}

it.each(['hidden', 'archived'] as const)('holds the original editor until the checked return from a %s chat completes', async flag => {
  await mount();
  const editor = () => get('.composer-input') as HTMLTextAreaElement;
  await type(editor(), 'Source draft');
  await close('other');
  const route = holdSwitch(other.id);
  await reopen();
  expect(editor().readOnly).toBe(true);
  await type(editor(), 'Late edit');
  await act(async () => changeVisibility(flag, other.id));
  let returned!: (snapshot: ReturnType<typeof displayed>) => void;
  bridge.open.mockReturnValueOnce(new Promise(done => { returned = done; }));
  await route.finish();
  expect(route.active()).toBe(other.id);
  expect(route.opens[1]).toEqual({
    sessionId: main.id, expectedWorkspace: workspace, expectedCreatedAt: main.created_at,
  });
  await reopen();
  expect(editor().readOnly).toBe(true);
  expect(editor().value).toBe('Source draft');
  expect(route.opens).toHaveLength(2);
  await act(async () => returned(displayed(main.id)));
  expect(route.active()).toBe(main.id);
  expect(editor().readOnly).toBe(false);
  expect(editor().value).toBe('Source draft');
  expect(tab('root').getAttribute('aria-selected')).toBe('true');
  expect(tab('other')).toBeNull();
  expect(JSON.parse(localStorage.getItem(SESSION_STATE_STORAGE_KEY)!)[flag]).toContain(other.id);
  expect(requests).not.toContain('set_session_archived');
});

it.each(['refused', 'ineligible', 'duplicate'] as const)(
  'uses the verified destination with its own draft if return to the original chat is %s', async reason => {
    saveDrafts({ [draftStorageKey(local.id)]: 'Destination draft' });
    const call = bridge.invoke;
    bridge.invoke = async (name, args) => {
      if (name === 'bootstrap' && reason === 'duplicate') {
        const start = displayed(main.id);
        return { ...start, sessions: [...start.sessions, { ...main }] };
      }
      return call(name, args);
    };
    await mount();
    await type(get('.composer-input'), 'Source draft');
    await close('local-1');
    const route = holdSwitch(local.id);
    await reopen();
    await act(async () => changeVisibility('archived', local.id, ...(reason === 'ineligible' ? [main.id] : [])));
    if (reason === 'refused') bridge.open.mockRejectedValueOnce(new Error('private return path'));
    await route.finish();
    expect(route.active()).toBe(local.id);
    expect(route.opens[0]).toEqual({
      sessionId: local.id, expectedWorkspace: workspace, expectedCreatedAt: local.created_at,
    });
    expect(tab('local-1').getAttribute('aria-selected')).toBe('true');
    expect((get('.composer-input') as HTMLTextAreaElement).value).toBe('Destination draft');
    expect(loadDrafts()[draftStorageKey(main.id)]).toBe('Source draft');
    expect(container.textContent).not.toContain('private return path');
    expect(JSON.parse(localStorage.getItem(SESSION_STATE_STORAGE_KEY)!).archived).toContain(local.id);
    expect(route.opens).toHaveLength(reason === 'refused' ? 2 : 1);
    expect(requests).not.toContain('set_session_archived');
  },
);

it('never tries to switch back from an unverified response or after losing the window', async () => {
  await mount();
  await close('local-1');
  const route = holdSwitch(local.id);
  await reopen();
  await act(async () => changeVisibility('hidden', local.id));
  const reply = displayed(local.id);
  reply.messages = [userMessage(MESSAGE_ID, 'Untrusted response', NOW, main.id)];
  await route.finish(reply);
  expect(route.opens).toHaveLength(1);
  expect(container.textContent).not.toContain('Untrusted response');
  expect(tab('root').getAttribute('aria-selected')).toBe('true');
  await close('other');
  const late = holdSwitch(other.id);
  await reopen();
  await act(async () => changeVisibility('hidden', other.id));
  act(() => root.unmount());
  root = createRoot(container);
  await late.finish();
  expect(late.opens).toHaveLength(1);
});

it('refuses a different creation stamp on a same-name live history item', async () => {
  await mount();
  await close('local-1');
  const route = holdSwitch(local.id);
  await reopen();
  await act(async () => changeVisibility('archived', local.id));
  const later = { ...local, created_at: local.created_at + 1 };
  await route.finish(snapshot({ workspace_path: workspace, session: later, sessions: [later] }));
  expect(route.opens).toEqual([{ sessionId: local.id, expectedWorkspace: workspace, expectedCreatedAt: local.created_at }]);
  expect(tab('root').getAttribute('aria-selected')).toBe('true');
  expect(tab('local-1')).toBeNull();
});

it('still reopens a live worker view by shortcut without promoting it to a root history row', async () => {
  await mount();
  await close('worker');
  await history();
  expect(closed()).toHaveLength(0);
  await key('Escape', query());
  await reopen();
  expect(bridge.open).toHaveBeenCalledExactlyOnceWith(worker.id);
  expect(tab('worker').getAttribute('aria-selected')).toBe('true');
});

const liveTab = 'tab:' + main.id;
const localTab = 'tab:' + local.id;
const otherTab = 'tab:' + other.id;

// Mount a real App twice. Only persisted data survives the restart.
async function closeForRestart(tabs = [{ id: localTab, sessionId: local.id }]) {
  const now = vi.spyOn(Date, 'now').mockReturnValue(NOW);
  const digests = vi.spyOn(crypto.subtle, 'digest');
  const original = bridge.invoke;
  const opens: unknown[] = [];
  bridge.invoke = async (name, args) => {
    if (name === 'get_home_overview') return {
      workspace_path: workspace,
      projects: [{ path: remote, name: 'workspace-two', session_count: 1, updated_at: NOW }],
      sessions: [{ ...other, workspace_path: remote }, { ...main, workspace_path: workspace }],
    };
    if (name === 'open_session_anywhere') opens.push(args);
    return original(name, args);
  };
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    openTabs: [...tabs, { id: liveTab, sessionId: main.id }], activeTabId: liveTab,
  }));
  let observed = 0;
  const settleIdentities = async () => {
    // A later owner lookup can discover another workspace after mount.
    // Drain actual WebCrypto work including any follow-up React effects.
    while (observed < digests.mock.results.length) {
      const pending = digests.mock.results.slice(observed);
      observed += pending.length;
      await act(async () => { await Promise.all(pending.map((result) => result.value)); });
    }
  };
  const start = async () => {
    await mount();
    await settleIdentities();
  };
  await start();
  await type(get('.composer-input'), 'Private draft');
  for (const item of tabs) await close(item.id);
  expect(loadClosedTabs().map((entry) => entry.id)).toEqual(tabs.map((t) => t.id));
  expect(localStorage.getItem(CLOSED_TABS_KEY)).not.toMatch(/Private|Local changes|Other project|classified|demo/);
  const restart = async (moved = false) => {
    act(() => root.unmount());
    root = createRoot(container);
    await start();
    expect(tab(liveTab).getAttribute('aria-selected')).toBe('true');
    const field = get('.composer-input') as HTMLTextAreaElement;
    if (moved) {
      expect(field.value).toBe('');
      expect(field.readOnly || field.disabled).toBe(true);
      expect(container.textContent).not.toContain('Private draft');
      const summary = get('.steer-recovery summary');
      await click(summary);
      expect(get('[aria-label="Saved draft"]').textContent).toBe('Private draft');
      expect(loadDrafts()[draftStorageKey(main.id)]).toBe('Private draft');
      await click(summary);
    } else {
      expect(field.value).toBe('Private draft');
    }
  };
  return { restart, now, opens, digests, settleIdentities };
}

it('reopens duplicate views in order across launches and consumes only the successful exact record', async () => {
  const copy = localTab + '~2';
  const { restart, opens } = await closeForRestart([localTab, copy].map((id) => ({ id, sessionId: local.id })));
  await restart();
  expect(opens).toHaveLength(0);
  await history();
  expect(closed()).toHaveLength(2);
  await key('Escape', query());
  await reopen();
  expect(tab(copy).getAttribute('aria-selected')).toBe('true');
  expect(tab(localTab)).toBeNull();
  expect(loadClosedTabs().map((item) => item.id)).toEqual([localTab]);
  await history();
  await click(closed()[0]!);
  expect(tab(localTab).getAttribute('aria-selected')).toBe('true');
  expect(tab(copy)).not.toBeNull();
  expect(opens).toEqual([{ sessionId: local.id, expectedWorkspace: workspace, expectedCreatedAt: local.created_at }]);
  expect(localStorage.getItem(CLOSED_TABS_KEY)).toBeNull();
  await restart();
  await reopen();
  expect(opens).toHaveLength(1);
});

it('restores a listed foreign workspace after a retry and rechecks provenance on both calls', async () => {
  const { restart, opens } = await closeForRestart([{ id: otherTab, sessionId: other.id }]);
  await restart();
  await history();
  expect(closed()[0]?.textContent).toContain(other.title);
  expect(panel().outerHTML).not.toContain(remote);
  bridge.open.mockRejectedValueOnce(new Error('Try again later'));
  await key('Enter', query());
  expect(tab(liveTab).getAttribute('aria-selected')).toBe('true');
  expect(loadClosedTabs()).toHaveLength(1);
  await reopen();
  const expected = { sessionId: other.id, expectedWorkspace: remote, expectedCreatedAt: other.created_at };
  expect(opens).toEqual([expected, expected]);
  expect(tab(otherTab).getAttribute('aria-selected')).toBe('true');
  expect(loadDrafts()[draftStorageKey(main.id)]).toBe('Private draft');
  expect(loadClosedTabs()).toHaveLength(0);
});

it.each(['moved', 'replaced', 'deleted', 'hidden', 'archived', 'expired', 'worker'])(
  'skips a %s target before host navigation', async (change) => {
    const { restart, now, opens } = await closeForRestart();
    const call = bridge.invoke;
    bridge.invoke = async (name, args) => {
      if (name === 'get_session_archives' && change === 'archived') return { [local.id]: true };
      if (name !== 'bootstrap') return call(name, args);
      const current = displayed(main.id);
      if (change === 'deleted') current.sessions = current.sessions.filter((row) => row.id !== local.id);
      if (change === 'moved') current.workspace_path = '/other/workspace';
      current.sessions = current.sessions.map((row) => row.id !== local.id ? row :
        change === 'replaced' ? { ...row, created_at: row.created_at + 1 } :
        change === 'worker' ? { ...row, parent_id: main.id } : row);
      return current;
    };
    if (change === 'hidden') localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ hidden: [local.id] }));
    if (change === 'expired') now.mockReturnValue(NOW + CLOSED_TAB_AGE + 1);
    await restart(change === 'moved');
    await reopen();
    await history();
    expect(closed()).toHaveLength(0);
    expect(opens).toHaveLength(0);
    expect(tab(liveTab).getAttribute('aria-selected')).toBe('true');
    if (change !== 'deleted') expect(loadClosedTabs()).toHaveLength(0);
  },
);

it.each(['changed', 'deleted', 'mixed reply'])('rejects a stale restore after navigation starts (%s)', async (change) => {
  const { restart, opens } = await closeForRestart();
  await restart();
  if (change === 'mixed reply') bridge.open.mockResolvedValueOnce({
    ...displayed(local.id), messages: [userMessage(MESSAGE_ID, 'Wrong workspace', NOW, main.id)],
  });
  else bridge.open.mockRejectedValueOnce(new Error(change === 'changed' ?
    'Host: The closed chat has moved or changed.' : 'session `' + local.id + '` was not found'));
  await reopen();
  await reopen();
  expect(opens).toHaveLength(1);
  expect(loadClosedTabs()).toHaveLength(0);
  expect(tab(liveTab).getAttribute('aria-selected')).toBe('true');
  expect(container.textContent).not.toContain('Wrong workspace');
  expect((get('.composer-input') as HTMLTextAreaElement).value).toBe('Private draft');
});

it('preserves a permission request when a delayed restore resolves, and blocks repeat attempts', async () => {
  const { restart, opens } = await closeForRestart();
  await restart();
  let resolve!: (reply: unknown) => void;
  bridge.open.mockReturnValueOnce(new Promise((done) => { resolve = done; }));
  await reopen();
  await reopen();
  await act(async () => bridge.agent?.({ payload: {
    type: 'permission_requested',
    request: { id: 'waiting', action: 'edit', session_id: main.id, target: 'main.rs' },
  } }));
  await act(async () => resolve(displayed(local.id)));
  await reopen();
  await history();
  expect(get('.permission-dialog')).not.toBeNull();
  expect(panel()).toBeNull();
  expect(tab(liveTab).getAttribute('aria-selected')).toBe('true');
  expect(loadClosedTabs()).toHaveLength(1);
  expect(opens).toHaveLength(1);
  expect(requests).not.toContain('reply_permission');
});

const signal = (name: string, payload: unknown) => act(async () => { bridge.events.get(name)!({ payload }); });
const permission = { id: 'approval', action: 'edit', session_id: main.id, target: 'main.rs' };
const askPermission = () => signal('agent-event', { type: 'permission_requested', request: permission });
const withdrawPermission = () => signal('agent-event', {
  type: 'permission_resolved', request_id: permission.id, decision: 'deny',
});
const question = { id: 'question', session_id: main.id, call_id: 'query', created_at: NOW,
  questions: [{ question: 'Check the result?', options: [{ label: 'Review' }], multiple: false, custom: true }] };
const secret = { id: 'secret', session_id: main.id, call_id: 'configuration', created_at: NOW,
  name: 'EXAMPLE_LOCAL', scope: 'project' };
const withdrawQuestion = () => signal('question-resolved', { id: question.id, status: 'cancelled' });
const withdrawSecret = () => signal('secret-resolved', { ...secret, status: 'cancelled' });
const composer = () => get('.composer-input') as HTMLTextAreaElement;
const locked = () => composer().readOnly || composer().disabled;

async function interruptedCreation(kind: 'new' | 'fork') {
  const origin = {
    ...displayed(main.id), running_session_ids: [local.id], running_session_id: local.id,
    messages: [userMessage(MESSAGE_ID, 'Original message')],
  };
  const copy = session({ id: '20000000-1000-4000-8000-100000000001', title: 'New fork' });
  const committed = kind === 'new' ? { ...origin, session: null, messages: [] } : {
    ...origin, session: copy, sessions: [copy, ...origin.sessions],
    messages: [userMessage(MESSAGE_ID, 'Copied message', NOW, copy.id)],
  };
  let finish!: (value: ReturnType<typeof snapshot>) => void;
  let fail!: (error: Error) => void;
  const creation = vi.fn(() => new Promise<ReturnType<typeof snapshot>>((resolve, reject) => {
    finish = resolve;
    fail = reject;
  }));
  const refresh = vi.fn(async (): Promise<ReturnType<typeof snapshot>> => committed);
  const call = bridge.invoke;
  bridge.invoke = (name, args) => {
    if (name === 'bootstrap') return creation.mock.calls.length ? refresh() : Promise.resolve(origin);
    if (name === (kind === 'new' ? 'begin_new_thread' : 'fork_session')) return creation();
    return call(name, args);
  };
  await mount();
  await type(composer(), 'Private draft');
  composer().focus();
  if (kind === 'new') {
    await key('n', composer(), { ctrlKey: true, code: 'KeyN' });
  } else {
    await key('k', composer(), { ctrlKey: true, shiftKey: true, code: 'KeyK' });
    await type(query(), 'Fork session');
    await click(get('.palette-row[aria-label="Fork session"]'));
  }
  expect(creation).toHaveBeenCalledOnce();
  expect(locked()).toBe(true);
  const ask = () => signal('agent-event', { type: 'permission_requested', request: {
    ...permission, session_id: local.id,
  } });
  return {
    creation, refresh, committed, ask,
    finish: () => act(async () => finish(committed)),
    fail: () => act(async () => fail(new Error('Not available'))),
  };
}

for (const route of ['new', 'fork'] as const) {
  it(`keeps the same sibling approval through ${route} creation and waits for an explicit reply receipt`, async () => {
    const { ask, finish, creation, refresh } = await interruptedCreation(route);
    const call = bridge.invoke;
    let ack!: (ok: boolean) => void;
    const reply = vi.fn((_args: unknown) => new Promise<boolean>(resolve => { ack = resolve; }));
    bridge.invoke = (name, args) => name === 'reply_permission' ? reply(args) : call(name, args);
    await ask();
    const prompt = get('.permission-dialog');
    expect(prompt).not.toBeNull();
    await finish();
    expect(get('.permission-dialog')).toBe(prompt);
    expect(locked()).toBe(true);
    expect(reply).not.toHaveBeenCalled();
    await click(get('[data-decision="deny"]'));
    expect(reply).toHaveBeenCalledExactlyOnceWith({ requestId: permission.id, decision: 'deny' });
    await withdrawPermission();
    expect(get('.permission-dialog')).toBeNull();
    expect(refresh).not.toHaveBeenCalled();
    expect(locked()).toBe(true);
    expect(composer().value).toBe('Private draft');
    await act(async () => ack(true));
    expect(refresh).toHaveBeenCalledOnce();
    expect(creation).toHaveBeenCalledOnce();
    expect(locked()).toBe(false);
    expect(composer().value).toBe('');
    expect(loadDrafts()[draftStorageKey(main.id)]).toBe('Private draft');
    expect(container.textContent?.includes('Copied message')).toBe(route === 'fork');
  });

  it(`keeps the original chat and a live approval after failed ${route} creation`, async () => {
    const { ask, fail, refresh } = await interruptedCreation(route);
    await ask();
    const dialog = get('.permission-dialog');
    await fail();
    expect(get('.permission-dialog')).toBe(dialog);
    await withdrawPermission();
    expect(locked()).toBe(false);
    expect(composer().value).toBe('Private draft');
    expect(container.textContent).toContain('Original message');
    expect(refresh).not.toHaveBeenCalled();
    expect(requests).not.toContain('reply_permission');
  });

  it(`rejects a stale ${route} destination after another question during a worker completion`, async () => {
    const { ask, finish, refresh, committed } = await interruptedCreation(route);
    await ask();
    await finish();
    await signal('question-asked', { ...question, session_id: local.id });
    await signal('agent-event', { type: 'turn_finished', session_id: worker.id, reason: 'completed', steps: 1 });
    await withdrawPermission();
    expect(get('.question-dock')).not.toBeNull();
    expect(get('.question-skip:disabled')).toBeNull();
    expect(locked()).toBe(true);
    expect(refresh).not.toHaveBeenCalled();
    const replacement = committed.session ? { ...committed.session, created_at: NOW + 1 } : main;
    refresh.mockResolvedValueOnce({ ...committed, session: replacement,
      sessions: [replacement], messages: [userMessage(MESSAGE_ID, 'Different owner', NOW, replacement.id)] });
    await withdrawQuestion();
    expect(refresh).toHaveBeenCalledOnce();
    expect(container.textContent).not.toContain('Different owner');
    expect(composer().value).toBe('Private draft');
    expect(locked()).toBe(false);
    expect(requests.filter(name => /reply_permission|answer_question|skip_question/.test(name))).toEqual([]);
  });
}

async function interruptedRestore() {
  const { restart, opens } = await closeForRestart();
  await restart();
  let finish!: (snapshot: ReturnType<typeof displayed>) => void;
  bridge.open.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  const call = bridge.invoke;
  const refresh = vi.fn(async () => displayed(local.id));
  bridge.invoke = (name, args) => name === 'bootstrap' ? refresh() : call(name, args);
  await reopen();
  expect(locked()).toBe(true);
  return { refresh, opens, finish: () => act(async () => finish(displayed(local.id))) };
}

it('still refreshes the same parent display once after nearby worker events', async () => {
  await mount();
  const schedule = vi.spyOn(window, 'setTimeout');
  try {
    for (let i = 0; i < 2; i++) {
      await signal('agent-event', { type: 'turn_finished', session_id: worker.id, reason: 'completed', steps: 1 });
    }
    const reads = () => requests.filter(name => name === 'bootstrap').length;
    const before = reads();
    const callbacks = schedule.mock.calls.flatMap(([fn, ms]) => ms === 350 && typeof fn === 'function' ? [fn] : []);
    await act(async () => { for (const callback of callbacks) callback(); });
    expect(reads()).toBe(before + 1);
  } finally {
    schedule.mockRestore();
  }
});

it.each(['same', 'changed', 'remounted'] as const)('limits a worker follow-up read to the original display (%s)', async mode => {
  const { finish, refresh, ask } = await interruptedCreation('new');
  await ask();
  await finish();
  const schedule = vi.spyOn(window, 'setTimeout');
  try {
    for (let i = 0; i < 2; i++) {
      await signal('agent-event', { type: 'turn_finished', session_id: worker.id, reason: 'completed', steps: 1 });
    }
    const callbacks = schedule.mock.calls.flatMap(([fn, ms]) => ms === 350 && typeof fn === 'function' ? [fn] : []);
    expect(callbacks.length).toBeGreaterThan(0);
    if (mode === 'remounted') {
      act(() => root.unmount());
      root = createRoot(container);
      await mount();
    }
    if (mode === 'changed') await withdrawPermission();
    const before = refresh.mock.calls.length;
    await act(async () => { for (const callback of callbacks) callback(); });
    expect(refresh).toHaveBeenCalledTimes(before);
    if (mode === 'same') {
      expect(get('.permission-dialog')).not.toBeNull();
      await withdrawPermission();
      expect(refresh).toHaveBeenCalledOnce();
    }
  } finally {
    schedule.mockRestore();
  }
});

it.each([
  ['.permission-dialog', askPermission, withdrawPermission],
  ['.question-dock', () => signal('question-asked', question), withdrawQuestion],
  ['.secret-prompt-dialog', () => signal('secret-requested', secret), withdrawSecret],
] as const)('holds a restored tab through %s and reconciles once after withdrawal', async (selector, ask, withdraw) => {
  const { finish, refresh, opens } = await interruptedRestore();
  await ask();
  const prompt = get(selector);
  expect(prompt).not.toBeNull();
  await finish();
  expect(get(selector)).toBe(prompt);
  expect(tab(liveTab).getAttribute('aria-selected')).toBe('true');
  expect(composer().value).toBe('Private draft');
  expect(locked()).toBe(true);
  await reopen();
  expect(loadClosedTabs()).toHaveLength(1);
  expect(refresh).not.toHaveBeenCalled();
  await withdraw();
  expect(get(selector)).toBeNull();
  expect(refresh).toHaveBeenCalledTimes(1);
  expect(opens).toHaveLength(1);
  expect(tab(localTab).getAttribute('aria-selected')).toBe('true');
  expect(composer().value).toBe('');
  expect(locked()).toBe(false);
  expect(loadDrafts()[draftStorageKey(main.id)]).toBe('Private draft');
  expect(loadClosedTabs()).toHaveLength(0);
  expect(requests.filter(name => /reply_permission|answer_question|skip_question|skip_secret/.test(name))).toEqual([]);
});

it('waits for the deliberate denial receipt even if the host removes the dialog first', async () => {
  const { refresh, finish, opens } = await interruptedRestore();
  const call = bridge.invoke;
  let ack!: (ok: boolean) => void;
  const reply = vi.fn((_args: unknown) => new Promise<boolean>(resolve => { ack = resolve; }));
  bridge.invoke = (name, args) => name === 'reply_permission' ? reply(args) : call(name, args);
  await askPermission();
  await finish();
  await click(get('[data-decision="deny"]'));
  expect(reply).toHaveBeenCalledExactlyOnceWith({ requestId: permission.id, decision: 'deny' });
  await withdrawPermission();
  expect(get('.permission-dialog')).toBeNull();
  expect(refresh).not.toHaveBeenCalled();
  expect(locked()).toBe(true);
  await act(async () => ack(true));
  expect(refresh).toHaveBeenCalledTimes(1);
  expect(opens).toHaveLength(1);
  expect(tab(localTab).getAttribute('aria-selected')).toBe('true');
  expect(locked()).toBe(false);
});

it('keeps a declined delivery open for a deliberate retry and waits for the next question', async () => {
  const { refresh, finish } = await interruptedRestore();
  const call = bridge.invoke;
  const deny = vi.fn().mockResolvedValueOnce(false).mockResolvedValueOnce(true);
  const skip = vi.fn().mockResolvedValue({ id: question.id, status: 'skipped' });
  bridge.invoke = async (name, args) => {
    if (name === 'reply_permission') return deny(args);
    if (name === 'check_permission_pending') return true;
    if (name === 'skip_question') return skip(args);
    return call(name, args);
  };
  await askPermission();
  await signal('question-asked', question);
  await finish();
  await click(get('[data-decision="deny"]'));
  expect(deny).toHaveBeenCalledTimes(1);
  expect(get('.permission-dialog')).not.toBeNull();
  expect(locked()).toBe(true);
  await click(get('[data-decision="deny"]'));
  expect(deny).toHaveBeenCalledTimes(2);
  expect(get('.permission-dialog')).toBeNull();
  expect(refresh).not.toHaveBeenCalled();
  expect(locked()).toBe(true);
  await click(get('.question-skip'));
  expect(skip).toHaveBeenCalledExactlyOnceWith({ questionId: question.id });
  expect(refresh).toHaveBeenCalledTimes(1);
  expect(tab(localTab).getAttribute('aria-selected')).toBe('true');
  expect(locked()).toBe(false);
});

it('retires delayed worker refreshes with the workbench that scheduled them', async () => {
  await mount();
  const call = bridge.invoke;
  const refresh = vi.fn(async () => displayed(main.id));
  bridge.invoke = (name, args) => name === 'bootstrap' ? refresh() : call(name, args);
  const finish = () => signal('agent-event', {
    type: 'turn_finished', session_id: worker.id, reason: 'completed', steps: 1,
  });
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  try {
    await finish();
    expect(refresh).toHaveBeenCalledTimes(1);
    await act(async () => { await vi.advanceTimersByTimeAsync(350); });
    expect(refresh).toHaveBeenCalledTimes(2);
    await finish();
    expect(refresh).toHaveBeenCalledTimes(3);
    act(() => root.unmount());
    root = createRoot(container);
    await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
    expect(refresh).toHaveBeenCalledTimes(3);
  } finally {
    vi.useRealTimers();
  }
});

it.each(['before', 'after'])('holds an approval when a completion refresh starts %s the switch receipt', async timing => {
  const { finish, opens, refresh } = await interruptedRestore();
  await askPermission();
  const dialog = get('.permission-dialog');
  let resolve!: (value: ReturnType<typeof displayed>) => void;
  if (timing === 'after') await finish();
  else refresh.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  await signal('agent-event', { type: 'turn_finished', session_id: worker.id, reason: 'completed', steps: 1 });
  if (timing === 'before') {
    await finish();
    await act(async () => resolve(displayed(local.id)));
  } else expect(refresh).not.toHaveBeenCalled();
  expect(locked()).toBe(true);
  expect(get('.permission-dialog')).toBe(dialog);
  expect(composer().value).toBe('Private draft');
  expect(tab(liveTab).getAttribute('aria-selected')).toBe('true');
  await withdrawPermission();
  expect(locked()).toBe(false);
  expect(opens).toHaveLength(1);
  expect(tab(localTab).getAttribute('aria-selected')).toBe('true');
});

it('falls back to the verified committed chat after a stalled read and ignores its late response', async () => {
  const { refresh, finish, opens } = await interruptedRestore();
  let resolve!: (value: ReturnType<typeof displayed>) => void;
  refresh.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  await askPermission();
  await finish();
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  try {
    await withdrawPermission();
    expect(locked()).toBe(true);
    await act(async () => { await vi.advanceTimersByTimeAsync(5001); });
    expect(tab(localTab).getAttribute('aria-selected')).toBe('true');
    expect(locked()).toBe(false);
    await type(composer(), 'Destination draft');
    await act(async () => resolve(displayed(other.id)));
    expect(opens).toHaveLength(1);
    expect(tab(localTab).getAttribute('aria-selected')).toBe('true');
    expect(composer().value).toBe('Destination draft');
  } finally {
    vi.useRealTimers();
  }
});

it('keeps the exact destination’s newer title when the interrupted host refresh lags a rename', async () => {
  const { refresh, finish } = await interruptedRestore();
  let resolve!: (value: ReturnType<typeof displayed>) => void;
  refresh.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  await askPermission();
  await finish();
  await withdrawPermission();
  await signal('agent-event', {
    type: 'session_updated', session_id: local.id, title: 'Rename during restore', updated_at: NOW + 50,
  });
  expect(container.textContent).toContain('Rename during restore');
  await act(async () => resolve(displayed(local.id)));
  expect(tab(localTab).getAttribute('aria-selected')).toBe('true');
  expect(tab(localTab).textContent).toContain('Rename during restore');
});

it('keeps a second request arriving during reconciliation and uses only the later display', async () => {
  const { refresh, finish, opens } = await interruptedRestore();
  let resolve!: (value: ReturnType<typeof displayed>) => void;
  refresh.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  const fresh = displayed(local.id);
  refresh.mockResolvedValueOnce({ ...fresh, messages: [{ ...userMessage(MESSAGE_ID, 'Updated while deciding'), session_id: local.id }] });
  await askPermission();
  await finish();
  await withdrawPermission();
  expect(refresh).toHaveBeenCalledTimes(1);
  await signal('secret-requested', secret);
  const modal = get('.secret-prompt-dialog');
  expect(modal).not.toBeNull();
  await act(async () => resolve(displayed(local.id)));
  expect(get('.secret-prompt-dialog')).toBe(modal);
  expect(composer().value).toBe('Private draft');
  expect(locked()).toBe(true);
  await withdrawSecret();
  expect(refresh).toHaveBeenCalledTimes(2);
  expect(opens).toHaveLength(1);
  expect(container.textContent).toContain('Updated while deciding');
  expect(locked()).toBe(false);
});

it.each([true, false])('keeps an approval during a return to an archived tab’s origin (returned %s)', async returned => {
  const { refresh, finish, opens } = await interruptedRestore();
  await act(async () => changeVisibility('archived', local.id));
  let settle!: (value: unknown) => void;
  bridge.open.mockReturnValueOnce(new Promise(done => { settle = done; }));
  await finish();
  expect(opens).toHaveLength(2);
  await askPermission();
  const modal = get('.permission-dialog');
  await act(async () => settle(returned ? displayed(main.id) : null));
  expect(get('.permission-dialog')).toBe(modal);
  expect(locked()).toBe(true);
  expect(composer().value).toBe('Private draft');
  expect(refresh).not.toHaveBeenCalled();
  await withdrawPermission();
  expect(locked()).toBe(false);
  expect(refresh).toHaveBeenCalledTimes(returned ? 0 : 1);
  expect(opens).toHaveLength(2);
  expect(composer().value).toBe(returned ? 'Private draft' : '');
  expect(loadDrafts()[draftStorageKey(main.id)]).toBe('Private draft');
  expect(JSON.parse(localStorage.getItem(SESSION_STATE_STORAGE_KEY)!).archived).toContain(local.id);
  expect(requests).not.toContain('reply_permission');
});

it.each(['stale', 'foreign', 'duplicate', 'worker', 'failed'] as const)('keeps exact draft ownership after a %s reconciliation', async reason => {
  const { refresh, finish, opens } = await interruptedRestore();
  const target = displayed(local.id);
  if (reason === 'failed') refresh.mockRejectedValueOnce(new Error('Private bridge diagnostic'));
  else refresh.mockResolvedValueOnce({
    ...target,
    session: { ...local, created_at: reason === 'stale' ? local.created_at + 1 : local.created_at,
      parent_id: reason === 'worker' ? main.id : null },
    sessions: reason === 'duplicate' ? [...target.sessions, local] : target.sessions,
    workspace_path: reason === 'foreign' ? remote : workspace,
    messages: [{ ...userMessage(MESSAGE_ID, 'Unverified transcript'), session_id: local.id }],
  });
  await askPermission();
  await finish();
  await withdrawPermission();
  expect(locked()).toBe(false);
  expect(opens).toHaveLength(1);
  expect(tab(reason === 'failed' ? localTab : liveTab).getAttribute('aria-selected')).toBe('true');
  expect(loadClosedTabs()).toHaveLength(reason === 'failed' ? 0 : 1);
  expect(composer().value).toBe(reason === 'failed' ? '' : 'Private draft');
  expect(loadDrafts()[draftStorageKey(main.id)]).toBe('Private draft');
  expect(container.textContent).not.toMatch(/Unverified transcript|Private bridge diagnostic/);
});

const olderOwner = { id: other.id, workspace_path: remote, created_at: other.created_at };
async function olderChat(duplicate = false) {
  const tabs = [{ id: otherTab, sessionId: other.id }];
  if (duplicate) tabs.push({ id: otherTab + '~2', sessionId: other.id });
  const state = await closeForRestart(tabs);
  const call = bridge.invoke;
  const lookup = vi.fn().mockResolvedValue([olderOwner]);
  let listed = true;
  let known = false;
  bridge.invoke = async (name, args) => {
    if (name === 'closed_chat_owners') return lookup(args);
    if (name === 'get_home_overview') return {
      workspace_path: workspace,
      projects: listed ? [{ path: remote, name: 'workspace-two', session_count: 300, updated_at: NOW }] : [],
      sessions: [{ ...main, workspace_path: workspace }, ...(known ? [{ ...other, workspace_path: remote }] : [])],
    };
    return call(name, args);
  };
  return { ...state, lookup, hideProject: () => { listed = false; }, provideHome: () => { known = true; } };
}

it('recovers duplicate older views in one batch and shows only a verified project label', async () => {
  const { restart, opens, lookup } = await olderChat(true);
  await restart();
  expect(lookup).toHaveBeenCalledExactlyOnceWith({ sessionIds: [other.id] });
  expect(opens).toEqual([]);
  await history();
  expect(closed()).toHaveLength(2);
  expect(closed()[0]?.textContent).toContain('Closed tab');
  expect(closed()[0]?.textContent).toContain('workspace-two');
  expect(panel().outerHTML).not.toContain(remote);
  expect(panel().outerHTML).not.toContain(other.title);
  expect(localStorage.getItem(CLOSED_TABS_KEY)).not.toContain(remote);
  expect(lookup).toHaveBeenCalledTimes(1);
  await key('Enter', query());
  expect(opens).toEqual([{ sessionId: other.id, expectedWorkspace: remote, expectedCreatedAt: other.created_at }]);
  expect(tab(otherTab + '~2').getAttribute('aria-selected')).toBe('true');
  expect(loadClosedTabs().map((item) => item.id)).toEqual([otherTab]);
  expect(loadDrafts()[draftStorageKey(main.id)]).toBe('Private draft');
});

it.each(['already listed', 'unlisted project', 'archived', 'empty', 'hidden', 'expired'])(
  'avoids the extra IPC for a saved chat that is %s', async (state) => {
    const { restart, lookup, hideProject, provideHome, now } = await olderChat();
    if (state === 'already listed') provideHome();
    if (state === 'unlisted project') hideProject();
    if (state === 'hidden') localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ hidden: [other.id] }));
    if (state === 'expired') now.mockReturnValue(NOW + CLOSED_TAB_AGE + 1);
    const request = bridge.invoke;
    bridge.invoke = async (name, args) => {
      if (name === 'get_session_archives' && state === 'archived') return { [other.id]: true };
      if (name === 'list_empty_sessions' && state === 'empty') return [other.id];
      return request(name, args);
    };
    await restart();
    await history();
    expect(lookup).not.toHaveBeenCalled();
    expect(closed()).toHaveLength(state === 'already listed' ? 1 : 0);
    expect(bridge.open).not.toHaveBeenCalled();
  },
);

it('keeps the original draft and retries the bounded lookup after an older-host error', async () => {
  const { restart, opens, lookup, settleIdentities } = await olderChat();
  lookup.mockRejectedValueOnce(new Error('unsupported'));
  await restart();
  await reopen();
  expect(opens).toEqual([]);
  expect(loadClosedTabs()).toHaveLength(1);
  expect((get('.composer-input') as HTMLTextAreaElement).value).toBe('Private draft');
  await history();
  await settleIdentities();
  expect(closed()).toHaveLength(1);
  expect(lookup).toHaveBeenCalledTimes(2);
  await key('Escape', query());
  await reopen();
  expect(opens).toEqual([{ sessionId: other.id, expectedWorkspace: remote, expectedCreatedAt: other.created_at }]);
});

it.each(['active changed', 'owner changed', 'waiting for visibility', 'withdrawn', 'two changes', 'absent'] as const)(
  'rechecks only the affected older chat after refreshing the project selector (%s)', async (change) => {
    const { restart, opens, lookup, settleIdentities } = await olderChat(true);
    const local = { path: workspace, name: 'demo', session_count: 2, updated_at: NOW };
    const away = { path: remote, name: 'workspace-two', session_count: 300, updated_at: NOW };
    const spare = { ...local, name: 'Other', path: '/work/unrelated' };
    let listed = [local, away, spare];
    const prior = bridge.invoke;
    let release!: (value: string[]) => void;
    const visibility = new Promise<string[]>(resolve => { release = resolve; });
    bridge.invoke = async (name, args) => {
      if (name === 'list_projects') return listed;
      if (name === 'get_home_overview') return { ...await prior(name, args) as object, projects: listed };
      if (name === 'list_empty_sessions' && change === 'waiting for visibility') return visibility;
      return prior(name, args);
    };
    let first!: (value: unknown[]) => void;
    let second!: (value: unknown[]) => void;
    lookup.mockReturnValueOnce(new Promise(resolve => { first = resolve; }));
    lookup.mockReturnValueOnce(new Promise(resolve => { second = resolve; }));
    const refresh = async () => {
      await click(get('.sidebar-project-switcher'));
      await key('Escape', document.activeElement!);
    };
    await restart();
    expect(lookup).toHaveBeenCalledTimes(change === 'waiting for visibility' ? 0 : 1);
    listed = change === 'withdrawn' ? [local, spare] : change === 'owner changed'
      ? [local, { ...away, session_count: 301 }, spare]
      : [{ ...local, updated_at: NOW + 1 }, away, spare];
    await refresh();
    await act(async () => release([]));
    expect(lookup).toHaveBeenCalledTimes(1);
    await act(async () => first([olderOwner]));
    const retry = change !== 'waiting for visibility' && change !== 'withdrawn';
    expect(lookup.mock.calls).toEqual(Array(retry ? 2 : 1).fill([{ sessionIds: [other.id] }]));
    if (retry) {
      await settleIdentities();
      await reopen();
      expect(opens).toEqual([]);
      if (change === 'two changes') {
        listed = [{ ...local, updated_at: NOW + 2 }, away, spare];
        await refresh();
      }
      await act(async () => second(change === 'absent' ? [] : [olderOwner]));
    }
    await settleIdentities();
    expect(lookup).toHaveBeenCalledTimes(retry ? 2 : 1);
    expect(opens).toEqual([]);
    expect((get('.composer-input') as HTMLTextAreaElement).value).toBe('Private draft');
    await reopen();
    if (change === 'withdrawn' || change === 'two changes' || change === 'absent') {
      expect(opens).toEqual([]);
      expect(loadClosedTabs()).toHaveLength(2);
    } else {
      expect(opens).toEqual([{ sessionId: other.id, expectedWorkspace: remote, expectedCreatedAt: other.created_at }]);
      expect(loadClosedTabs().map(tab => tab.id)).toEqual([otherTab]);
    }
  },
);

it('ignores a late older-chat result after a project disappears while the lookup is pending', async () => {
  const { restart, lookup, hideProject } = await olderChat();
  let finish!: (value: unknown) => void;
  lookup.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await restart();
  expect(lookup).toHaveBeenCalledTimes(1);
  hideProject();
  await history();
  await act(async () => finish([olderOwner]));
  expect(closed()).toHaveLength(0);
  await key('Escape', query());
  await reopen();
  expect(lookup).toHaveBeenCalledTimes(1);
  expect(bridge.open).not.toHaveBeenCalled();
  expect(tab(liveTab).getAttribute('aria-selected')).toBe('true');
});

it('keeps one verification across history refreshes and never redirects Enter to another chat', async () => {
  const digest = crypto.subtle.digest.bind(crypto.subtle);
  const { restart, opens, lookup, digests, settleIdentities } = await olderChat();
  lookup.mockRejectedValueOnce(new Error('unsupported'));
  await restart();
  const initialCalls = digests.mock.calls.length;
  let release!: () => void;
  const gate = new Promise<void>((resolve) => { release = resolve; });
  digests.mockImplementationOnce(async (algorithm, bytes) => {
    const answer = await digest(algorithm, bytes);
    await gate;
    return answer;
  });
  try {
    for (let attempt = 0; attempt < 2; attempt++) {
      await history();
      expect(closed()).toHaveLength(0);
      expect(panel().textContent).toContain('Checking closed tabs');
      expect(panel().outerHTML).not.toContain(remote);
      expect(get('.palette-recent-row').textContent).toContain(local.title);
      await key('Enter', query());
      expect(panel()).not.toBeNull();
      expect(opens).toEqual([]);
      expect(tab(liveTab).getAttribute('aria-selected')).toBe('true');
      if (attempt === 0) await key('Escape', query());
    }
    expect(lookup).toHaveBeenCalledTimes(2);
    expect(digests).toHaveBeenCalledTimes(initialCalls + 1);
    expect(loadClosedTabs()).toHaveLength(1);
    expect((get('.composer-input') as HTMLTextAreaElement).value).toBe('Private draft');
  } finally {
    release();
    await settleIdentities();
  }
  expect(panel().textContent).not.toContain('Checking closed tabs');
  expect(closed()).toHaveLength(1);
  await key('Enter', query());
  expect(opens).toEqual([{ sessionId: other.id, expectedWorkspace: remote, expectedCreatedAt: other.created_at }]);
  expect(loadDrafts()[draftStorageKey(main.id)]).toBe('Private draft');
});
