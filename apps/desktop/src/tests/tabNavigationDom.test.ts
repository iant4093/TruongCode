// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { draftStorageKey, loadDrafts, saveDrafts } from '../lib/drafts';
import { loadPreferences, PREFS_STORAGE_KEY } from '../lib/preferences';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';
import { loadWorkspaceDrafts, patchDraft, replaceWorkspaceDrafts } from '../lib/workspaceDrafts';
import { TAB_SECTIONS_KEY } from '../lib/tabSections';
import { MESSAGE_ID, NOW, session, snapshot, userMessage } from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(),
  receive: null as ((event: { payload: unknown }) => void) | null,
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, fn: typeof host.receive) => {
    if (name === 'agent-event') host.receive = fn;
    return () => { if (host.receive === fn) host.receive = null; };
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const alpha = session({ title: 'Alpha' });
const beta = session({ title: 'Beta', id: '22222222-2222-4222-8222-222222222222' });
const gamma = session({ title: 'Gamma', id: '33333333-3333-4333-8333-333333333333' });
const delta = session({ title: 'Delta', id: '44444444-4444-4444-8444-444444444444' });
const other = session({ title: 'Outside', id: '55555555-5555-4555-8555-555555555555' });
const sessions = [alpha, beta, gamma, delta];
const display = (s: typeof alpha) => snapshot({
  session: s, sessions, messages: [userMessage(MESSAGE_ID, 'Request', NOW, s.id)],
});
type Reply = ReturnType<typeof display>;
const queue: { target: typeof alpha; complete: (result: Reply | PromiseLike<Reply>) => void }[] = [];
const active = () => document.querySelector<HTMLElement>('[role=tab][aria-selected=true]')?.dataset.tabId;
const tab = (name: string) => document.querySelector<HTMLElement>('[role=tab][data-tab-id="' + name + '"]')!;
const composer = () => document.querySelector<HTMLTextAreaElement>('.composer-input')!;
const loads = () => host.invoke.mock.calls.filter(([cmd]) => cmd === 'load_session').map(([,args]) => args.sessionId);
let container: HTMLElement;
let root: Root;

beforeEach(() => {
  queue.length = 0;
  host.invoke.mockReset().mockImplementation(async (name: string, args?: { sessionId: string }) => {
    switch (name) {
      case 'get_session_archives': return {};
      case 'bootstrap': return display(alpha);
      case 'load_session': {
        const target = sessions.find((s) => s.id === args?.sessionId);
        if (!target) throw new Error('Unexpected session');
        return new Promise<Reply>((complete) => { queue.push({ target, complete }); });
      }
      case 'get_home_overview': return {
        workspace_path: '/work/demo', projects: [], sessions: [{ ...other, workspace_path: '/work/other' }],
      };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'list_empty_sessions':
      case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected command ' + name);
    }
  });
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
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  localStorage.clear();
  expect(host.invoke.mock.calls.filter(([cmd]) =>
    /^(send_prompt|new_session|open_session_anywhere|reply_permission|cancel_turn|stop_turn|delete_session)$/.test(cmd)))
    .toEqual([]);
  expect(queue).toHaveLength(0);
});

async function mount(top = false, keymapOverrides = {}) {
  const openTabs = sessions.map((s) => ({ id: s.title, sessionId: s.id }));
  openTabs.push({ id: 'Beta2', sessionId: beta.id }, { id: 'Outside', sessionId: other.id });
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    openTabs, activeTabId: 'Alpha', interfaceLayout: top ? 'top' : 'side', keymapOverrides,
  }));
  saveDrafts({ [draftStorageKey(alpha.id)]: 'A draft', [draftStorageKey(beta.id)]: 'B draft' });
  await act(async () => root.render(createElement(App)));
  await act(async () => { composer().focus(); });
  expect(active()).toBe('Alpha');
}

async function press(key: string, options: KeyboardEventInit = {}, element: EventTarget = composer()) {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options });
  await act(async () => { element.dispatchEvent(event); });
  expect(event.defaultPrevented).toBe(true);
}
const next = (repeat = false) => press('Tab', { ctrlKey: true, repeat });
const previous = () => press('Tab', { ctrlKey: true, shiftKey: true });
const digit = (n: number) => press(String(n), { code: 'Digit' + n, ctrlKey: true });
async function finish(expected: typeof alpha, result?: Reply | 'fail') {
  expect(queue.map((item) => item.target.id)).toEqual([expected.id]);
  const { complete } = queue.shift()!;
  await act(async () => {
    complete(result === 'fail' ? Promise.reject(new Error('Cannot load chat')) : result ?? display(expected));
  });
}

describe('saved tabs on a live host', () => {
  it.each(['rejected', 'malformed', 'array', 'invalid id'])(
    'requires a fresh selection after retrying a %s archive read', async reason => {
      let release!: (rows: Record<string, boolean>) => void;
      const retry = new Promise<Record<string, boolean>>(done => { release = done; });
      const archives = vi.fn(async () => {
        if (archives.mock.calls.length > 1) return retry;
        if (reason === 'rejected') throw new Error('Unavailable');
        if (reason === 'array') return [];
        return reason === 'malformed' ? { [beta.id]: 'false' } : { unknown: false };
      });
      const initial = host.invoke.getMockImplementation()!;
      host.invoke.mockImplementation((name, args) => name === 'get_session_archives' ? archives() : initial(name, args));
      await mount();
      await next();
      await act(async () => tab('Beta2').click());
      expect(archives).toHaveBeenCalledTimes(2);
      expect(active()).toBe('Alpha');
      expect(composer().value).toBe('A draft');
      expect(loads()).toEqual([]);
      await act(async () => release({ [beta.id]: false }));
      expect(loads()).toEqual([]);
      await act(async () => tab('Beta2').click());
      await finish(beta);
      expect(active()).toBe('Beta2');
      expect(composer().value).toBe('B draft');
    },
  );
});

describe('resume the previous primary chat', () => {
  const previousKey = 'truongcode.previous-tab.v1';
  const duplicate = 'tab:' + alpha.id + '~2';
  const resume = () => Array.from(container.querySelectorAll('button'))
    .find(button => button.textContent === 'Resume previous chat');

  // Mount twice, retaining only real persisted state between documents.
  async function saveView(layout = 'side') {
    const digests = vi.spyOn(crypto.subtle, 'digest');
    let observed = 0;
    async function launch() {
      await act(async () => root.render(createElement(App)));
      while (observed < digests.mock.results.length) {
        const pending = digests.mock.results.slice(observed);
        observed += pending.length;
        await act(async () => { await Promise.all(pending.map(result => result.value)); });
      }
    }
    const openTabs = [alpha, beta, alpha].map((s, i) => ({
      id: i === 2 ? duplicate : 'tab:' + s.id, sessionId: s.id,
    }));
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
      openTabs, activeTabId: duplicate, interfaceLayout: layout,
    }));
    saveDrafts({ [draftStorageKey(alpha.id)]: 'Retained Alpha draft' });
    await launch();
    expect(loadPreferences().activeTabId).toBe(duplicate);
    expect(resume()).toBeUndefined();
    const receipt = localStorage.getItem(previousKey);
    expect(JSON.parse(receipt!)).toMatchObject({ id: duplicate, sessionId: alpha.id, createdAt: alpha.created_at });
    expect(receipt).not.toMatch(/Alpha|Retained|demo|Request/);
    const initial = host.invoke.getMockImplementation()!;
    return async (overrides: Partial<Reply> = {}, waiting?: Promise<unknown[]>) => {
      act(() => root.unmount());
      root = createRoot(container);
      host.invoke.mockImplementation(async (name: string, args?: unknown) => {
        if (name === 'bootstrap') return snapshot({ session: null, sessions, ...overrides });
        if (waiting && name === 'pending_questions') return waiting;
        return initial(name, args);
      });
      await launch();
    };
  }

  it.each(['top', 'side'])('checks saved views before restoring a tab by click or keyboard in %s', async layout => {
    let release!: (rows: Record<string, boolean>) => void;
    const read = new Promise<Record<string, boolean>>(done => { release = done; });
    const initial = host.invoke.getMockImplementation()!;
    let checking = false;
    host.invoke.mockImplementation((name, args) =>
      name === 'get_session_archives' && checking ? read : initial(name, args));
    const restart = await saveView(layout);
    checking = true;
    await restart();
    const saved = loadPreferences().openTabs;
    await act(async () => tab(duplicate).click());
    await previous();
    await digit(1);
    expect(loads()).toEqual([]);
    expect(loadPreferences().openTabs).toEqual(saved);
    expect(loadPreferences().activeTabId).toBeNull();
    expect(resume()).toBeUndefined();
    await act(async () => release({ [alpha.id]: true }));
    expect(tab(duplicate)).toBeNull();
    expect(tab('tab:' + alpha.id)).toBeNull();
    expect(loads()).toEqual([]);
    expect(loadDrafts()[draftStorageKey(alpha.id)]).toBe('Retained Alpha draft');
    expect(composer().value).toBe('');
    await digit(1);
    await finish(beta);
    expect(loads()).toEqual([beta.id]);
  });

  it.each(['top', 'side', 'inbox'])('resumes the exact duplicate once in %s after a deliberate click', async layout => {
    const restart = await saveView(layout);
    await restart();
    expect(composer().value).toBe('');
    expect(loadPreferences().activeTabId).toBeNull();
    expect(loads()).toEqual([]);
    await act(async () => resume()!.click());
    expect(resume()).toBeUndefined();
    await finish(alpha);
    expect(loads()).toEqual([alpha.id]);
    expect(loadPreferences().activeTabId).toBe(duplicate);
    expect(composer().value).toBe('Retained Alpha draft');
  });

  it('waits for startup requests and abandons the offer if the blank editor was touched', async () => {
    const restart = await saveView();
    let resolve!: (value: unknown[]) => void;
    await restart({}, new Promise(accept => { resolve = accept; }));
    expect(resume()).toBeUndefined();
    await act(async () => resolve([]));
    expect(resume()).toBeDefined();
    for (const text of ['A new thought', '']) {
      await act(async () => {
        const field = composer();
        Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, text);
        field.dispatchEvent(new InputEvent('input', { bubbles: true }));
      });
      expect(resume()).toBeUndefined();
    }
    expect(loads()).toEqual([]);
  });

  it('keeps an unanswered request ahead of startup navigation', async () => {
    const restart = await saveView();
    await restart({}, Promise.resolve([{
      id: gamma.id, session_id: beta.id, call_id: 'ask', created_at: NOW,
      questions: [{ question: 'Which folder?', options: [{ label: 'Docs' }], multiple: false, custom: true }],
    }]));
    expect(container.textContent).toContain('Which folder?');
    expect(resume()).toBeUndefined();
    expect(loads()).toEqual([]);
  });

  it('leaves older saved tabs without a verified receipt available for manual navigation', async () => {
    const restart = await saveView();
    localStorage.removeItem(previousKey);
    await restart();
    expect(resume()).toBeUndefined();
    expect(loads()).toEqual([]);
    await digit(3);
    await finish(alpha);
    expect(loadPreferences().activeTabId).toBe(duplicate);
    expect(composer().value).toBe('Retained Alpha draft');
  });

  it('does not offer an untouched blank startup twice', async () => {
    const restart = await saveView();
    await restart();
    expect(resume()).toBeDefined();
    await restart();
    expect(resume()).toBeUndefined();
    expect(loads()).toEqual([]);
  });

  it.each(['missing', 'recreated', 'worker', 'wrong project', 'hidden', 'archived', 'busy', 'draft', 'reused tab'])(
    'ignores an unavailable startup view (%s)', async reason => {
      const restart = await saveView();
      const overrides: Partial<Reply> = {};
      if (reason === 'missing') overrides.sessions = [beta];
      if (reason === 'recreated') overrides.sessions = [{ ...alpha, created_at: alpha.created_at + 1 }];
      if (reason === 'worker') overrides.sessions = [{ ...alpha, parent_id: beta.id }, beta];
      if (reason === 'wrong project') overrides.workspace_path = '/work/separate';
      if (reason === 'hidden' || reason === 'archived') {
        localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ [reason]: [alpha.id] }));
      }
      if (reason === 'busy') Object.assign(overrides, { busy: true, running_session_id: alpha.id });
      if (reason === 'draft') {
        const book = loadWorkspaceDrafts();
        const path = '/work/demo';
        expect(replaceWorkspaceDrafts(book, patchDraft(book, path, { text: 'Unsent draft' }), path)).toBe(true);
      }
      if (reason === 'reused tab') {
        const prefs = loadPreferences();
        const openTabs = prefs.openTabs.map(row => row.id === duplicate ? { ...row, lastUsedAt: 14 } : row);
        localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ ...prefs, openTabs }));
      }
      await restart(overrides);
      expect(resume()).toBeUndefined();
      if (reason === 'draft') expect(composer().value).toBe('Unsent draft');
      expect(loads()).toEqual([]);
    },
  );

  it('rechecks visibility at activation even before a storage event arrives', async () => {
    const restart = await saveView();
    await restart();
    const button = resume()!;
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ hidden: [alpha.id] }));
    await act(async () => button.click());
    expect(resume()).toBeUndefined();
    expect(loads()).toEqual([]);
  });

  it.each(['hidden', 'generation', 'external'])('refuses a stale pending resume after a %s change', async reason => {
    const restart = await saveView();
    await restart();
    await act(async () => resume()!.click());
    expect(loads()).toEqual([alpha.id]);
    if (reason === 'hidden') {
      localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ hidden: [alpha.id] }));
    }
    if (reason === 'external') {
      const prefs = loadPreferences();
      localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ ...prefs, activeTabId: 'tab:' + beta.id }));
    }
    await finish(alpha, reason === 'generation' ? display({ ...alpha, created_at: alpha.created_at + 1 }) : undefined);
    expect(composer().value).toBe('');
    expect(resume()).toBeUndefined();
    expect(loadPreferences().activeTabId).toBe(reason === 'external' ? 'tab:' + beta.id : null);
    expect(loads()).toEqual([alpha.id]);
  });

  it('keeps a failed resume on the blank composer without retrying or discarding the saved draft', async () => {
    const restart = await saveView();
    await restart();
    await act(async () => resume()!.click());
    await finish(alpha, 'fail');
    expect(composer().value).toBe('');
    expect(loadPreferences().activeTabId).toBeNull();
    expect(loadDrafts()[draftStorageKey(alpha.id)]).toBe('Retained Alpha draft');
    expect(resume()).toBeUndefined();
    expect(loads()).toEqual([alpha.id]);
  });

  it('expires a replaced offer and never overwrites a later selection on unmount', async () => {
    const restart = await saveView();
    await restart();
    expect(resume()).toBeDefined();
    const prefs = loadPreferences();
    const newer = { id: 'tab:' + beta.id, sessionId: beta.id, lastUsedAt: NOW + 9 };
    const openTabs = prefs.openTabs.map(tab => tab.id === newer.id ? newer : tab);
    const receipt = JSON.stringify({ ...JSON.parse(localStorage.getItem(previousKey)!), ...newer, createdAt: beta.created_at });
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ ...prefs, openTabs, activeTabId: newer.id }));
    localStorage.setItem(previousKey, receipt);
    await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key: previousKey, newValue: receipt })); });
    expect(resume()).toBeUndefined();
    act(() => root.unmount());
    root = createRoot(container);
    expect(localStorage.getItem(previousKey)).toBe(receipt);
    expect(loadPreferences().activeTabId).toBe(newer.id);
    expect(loads()).toEqual([]);
  });
});

describe('returning to the current chat after browsing the tab strip', () => {
  it.each([0, 1])('reveals only the current duplicate without taking focus (click detail %s)', async detail => {
    await mount();
    await act(async () => tab('Beta2').click());
    await finish(beta);
    expect(active()).toBe('Beta2');
    const strip = tab('Beta2').parentElement!;
    Object.defineProperties(strip, {
      offsetWidth: { value: 200 }, clientWidth: { value: 200 }, scrollWidth: { value: 600 },
    });
    strip.getBoundingClientRect = () => new DOMRect(20, 10, 240, 30);
    for (const [index, row] of Array.from(strip.querySelectorAll<HTMLElement>('[role=tab]')).entries()) {
      row.getBoundingClientRect = () => new DOMRect(20 + (index * 100 - strip.scrollLeft) * 1.2, 10, 120, 30);
    }
    const selected = tab('Beta2');
    const row = container.querySelector<HTMLButtonElement>('.session-row[data-session-id="' + beta.id + '"]')!;
    const field = composer();
    strip.scrollLeft = 0;
    const original = loadPreferences().openTabs;
    await act(async () => {
      field.focus();
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, 'Draft in progress');
      field.dispatchEvent(new InputEvent('input', { bubbles: true }));
    });
    expect(strip.scrollLeft).toBe(0);
    expect(loadPreferences().openTabs).toEqual(original);
    expect(selected.getBoundingClientRect().left).toBeGreaterThan(strip.getBoundingClientRect().right);
    await act(async () => {
      field.setSelectionRange(2, 5);
      if (!detail) row.focus();
      row.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, detail }));
    });
    const bounds = strip.getBoundingClientRect();
    expect(selected.getBoundingClientRect().left).toBeGreaterThanOrEqual(bounds.left);
    expect(selected.getBoundingClientRect().right).toBeLessThanOrEqual(bounds.right);
    const updated = loadPreferences().openTabs;
    expect(updated.filter(item => item.id !== 'Beta2')).toEqual(original.filter(item => item.id !== 'Beta2'));
    expect(updated.find(item => item.id === 'Beta2')!.lastUsedAt)
      .toBeGreaterThan(original.find(item => item.id === 'Beta2')!.lastUsedAt!);
    expect(active()).toBe('Beta2');
    expect(document.activeElement).toBe(detail ? field : row);
    expect([field.selectionStart, field.selectionEnd]).toEqual([2, 5]);
    expect(composer().value).toBe('Draft in progress');
    expect(loads()).toEqual([beta.id]);
  });

  it.each(['workspace', 'created', 'parent'])('leaves an ambiguous current view untouched after a %s change', async change => {
    const initial = host.invoke.getMockImplementation()!;
    host.invoke.mockImplementation((name, args) => name === 'get_home_overview' ? Promise.resolve({
      workspace_path: '/work/demo', projects: [], sessions: [{
        ...alpha, workspace_path: change === 'workspace' ? '/work/other' : '/work/demo',
        created_at: alpha.created_at + (change === 'created' ? 1 : 0), parent_id: change === 'parent' ? beta.id : null,
      }],
    }) : initial(name, args));
    await mount();
    const original = loadPreferences().openTabs;
    const row = container.querySelector<HTMLButtonElement>('.session-row.is-active')!;
    await act(async () => row.click());
    expect(loadPreferences().openTabs).toEqual(original);
    expect(active()).toBe('Alpha');
    expect(composer().value).toBe('A draft');
    expect(loads()).toEqual([]);
  });

  it('does not treat a multi-selection gesture as returning to the chat', async () => {
    await mount();
    const original = loadPreferences().openTabs;
    const row = container.querySelector<HTMLButtonElement>('.session-row.is-active')!;
    await act(async () => {
      row.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, ctrlKey: true, detail: 1 }));
    });
    expect(loadPreferences().openTabs).toEqual(original);
    expect(active()).toBe('Alpha');
    expect(composer().value).toBe('A draft');
    expect(loads()).toEqual([]);
  });
});

describe.each([false, true])('tab Close focus and rollback (top=%s)', top => {
  const button = (id: string) => tab(id).querySelector<HTMLButtonElement>('.session-tab-close, .top-tab-close')!;
  const close = (id: string, detail = 0) => act(async () => {
    const target = button(id);
    target.focus();
    target.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, detail }));
  });

  it.each([false, true])('keeps the next draft out of the path of Enter (busy=%s)', async busy => {
    if (busy) {
      const prior = host.invoke.getMockImplementation()!;
      host.invoke.mockImplementation((name, args) => name === 'bootstrap'
        ? Promise.resolve({ ...display(alpha), busy, running_session_id: alpha.id, running_session_ids: [alpha.id] })
        : prior(name, args));
    }
    await mount(top);
    await close('Alpha');
    await finish(beta, busy ? { ...display(beta), running_session_id: alpha.id, running_session_ids: [alpha.id] } : undefined);
    expect(tab('Alpha')).toBeNull();
    expect(active()).toBe('Beta');
    expect(composer().value).toBe('B draft');
    expect(document.activeElement).toBe(button('Beta'));
    await press('Enter', { repeat: true }, button('Beta'));
    expect(loads()).toEqual([beta.id]);
    expect(loadDrafts()[draftStorageKey(alpha.id)]).toBe('A draft');
    await close('Beta');
    await finish(gamma);
    expect(document.activeElement).toBe(button('Gamma'));
    expect(loadDrafts()[draftStorageKey(beta.id)]).toBe('B draft');
  });

  it.each([0, 1])('keeps origin and destination while the adjacent load can still fail (click detail %s)', async detail => {
    await mount(top);
    await close('Alpha', detail);
    await close('Beta', detail);
    await close('Alpha', detail);
    await finish(beta, 'fail');
    expect(loads()).toEqual([beta.id]);
    expect(active()).toBe('Alpha');
    expect(loadPreferences().openTabs.map(t => t.id)).toEqual(['Alpha', 'Beta', 'Gamma', 'Delta', 'Beta2', 'Outside']);
    expect(composer().value).toBe('A draft');
    expect(document.activeElement).toBe(button('Alpha'));
  });

  it('follows the next then previous visible close button without activating either chat', async () => {
    await mount(top);
    await close('Delta');
    expect(document.activeElement).toBe(button('Beta2'));
    await close('Outside');
    expect(document.activeElement).toBe(button('Beta2'));
    expect(active()).toBe('Alpha');
    expect(loads()).toEqual([]);
    expect(composer().value).toBe('A draft');
  });

  it('preserves deliberate focus movement during a slow keyboard close', async () => {
    await mount(top);
    await close('Alpha');
    await act(async () => { tab('Delta').focus(); });
    await finish(beta);
    expect(active()).toBe('Beta');
    expect(document.activeElement).toBe(tab('Delta'));
  });

  it('keeps the normal composer focus after a pointer close', async () => {
    await mount(top);
    await close('Alpha', 1);
    await finish(beta);
    expect(document.activeElement).toBe(composer());
    expect(composer().value).toBe('B draft');
  });
});

describe('keyboard tab loads', () => {
  it.each([false, true])('resolves each repeat, mixed direction and digit against the intended view (top=%s)', async (top) => {
    await mount(top);
    await next();
    expect(active()).toBe('Beta');
    await next(true);
    await next(true);
    await previous();
    expect(loads()).toEqual([beta.id]);
    await finish(beta);
    expect(active()).toBe('Gamma');
    expect(loads()).toEqual([beta.id, gamma.id]);
    await digit(4);
    await next();
    await finish(gamma);
    expect(active()).toBe('Beta2');
    await finish(beta);
    expect(active()).toBe('Beta2');
    expect(document.activeElement).toBe(composer());
    expect(composer().value).toBe('B draft');
    await digit(1);
    await finish(alpha);
    expect(composer().value).toBe('A draft');
    expect(loads()).toEqual([beta.id, gamma.id, beta.id, alpha.id]);
  });

  it('uses custom bindings and transfers a duplicate view without reloading its chat', async () => {
    await mount(false, { nextTab: ['F2'], prevTab: ['F3'] });
    await press('F2', { code: 'F2' });
    await digit(5);
    await press('F3', { code: 'F3' });
    await press('F2', { code: 'F2' });
    await finish(beta);
    expect(active()).toBe('Beta2');
    expect(document.activeElement).toBe(composer());
    expect(loads()).toEqual([beta.id]);
  });

  it.each(['blur editor', 'switch focus', 'switch back'])(
    'abandons queued hops after a user focus change (%s) across a replaced editor', async (reason) => {
      await mount();
      const original = composer();
      await next();
      await next(true);
      await act(async () => {
        if (reason === 'blur editor') original.blur();
        else tab('Alpha').focus();
        if (reason === 'switch back') original.focus();
      });
      await finish(beta);
      expect(original.isConnected).toBe(false);
      expect(composer().value).toBe('B draft');
      expect(active()).toBe('Beta');
      expect(loads()).toEqual([beta.id]);
      expect(document.activeElement).toBe(reason === 'switch focus' ? tab('Alpha') : document.body);
    });

  it('returns to the exact origin after reversing during the first load', async () => {
    await mount();
    await next();
    await previous();
    expect(active()).toBe('Beta');
    await finish(beta);
    await finish(alpha);
    expect(active()).toBe('Alpha');
    expect(composer().value).toBe('A draft');
  });

  it('keeps the original focused tab stable through intermediate and final replies', async () => {
    await mount();
    const origin = tab('Alpha');
    await act(async () => origin.focus());
    await press('Tab', { ctrlKey: true }, origin);
    await press('Tab', { ctrlKey: true, repeat: true }, origin);
    await finish(beta);
    await finish(gamma);
    expect(document.activeElement).toBe(origin);
    expect(active()).toBe('Gamma');
  });

  it.each(['blur', 'pointerdown', 'click', 'contextmenu', 'visibilitychange', 'compositionstart',
    'paste', 'beforeinput', 'focus', 'key', 'sections', 'permission', 'unmount'])(
    'abandons the follow-up after %s, even if the blocker goes away', async (reason) => {
      await mount();
      await next();
      await next(true);
      await act(async () => {
        if (reason === 'key') composer().dispatchEvent(new KeyboardEvent('keydown', { key: 'x', bubbles: true }));
        else if (reason === 'focus') tab('Alpha').focus();
        else if (reason === 'sections') {
          localStorage.setItem(TAB_SECTIONS_KEY, JSON.stringify([{
            id: 'group', name: 'Changed', workspace: '/work/demo', folded: false, recentFolded: false,
            members: [gamma.id, alpha.id],
          }]));
          window.dispatchEvent(new StorageEvent('storage', { key: TAB_SECTIONS_KEY }));
        } else if (reason === 'permission') {
          host.receive!({ payload: { type: 'permission_requested', request: {
            id: 'pending', session_id: alpha.id, action: 'edit', target: 'src/main.rs',
          } } });
          host.receive!({ payload: { type: 'permission_resolved', request_id: 'pending', decision: 'deny' } });
        } else if (reason === 'unmount') root.render(null);
        else if (reason === 'visibilitychange') document.dispatchEvent(new Event(reason));
        else window.dispatchEvent(new Event(reason));
      });
      await finish(beta);
      expect(loads()).toEqual([beta.id]);
      if (reason === 'focus') expect(document.activeElement).toBe(tab('Alpha'));
    });

  it('preserves a real edit made to the departing chat without scheduling a later jump', async () => {
    await mount();
    await next();
    await next(true);
    await act(async () => {
      const field = composer();
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, 'Edited while loading');
      field.dispatchEvent(new InputEvent('input', { bubbles: true }));
    });
    await finish(beta);
    expect(loads()).toEqual([beta.id]);
    expect(loadDrafts()[draftStorageKey(alpha.id)]).toBe('Edited while loading');
    expect(composer().value).toBe('B draft');
  });

  it('never speculates across projects or queues against a pointer-originated request', async () => {
    await mount();
    expect(tab('Outside')).toBeTruthy();
    await next();
    await next();
    await digit(6);
    await finish(beta);
    expect(loads()).toEqual([beta.id]);
    await act(async () => tab('Alpha').click());
    await next();
    await finish(alpha);
    expect(loads()).toEqual([beta.id, alpha.id]);
  });

  it.each(['failure', 'wrong id', 'new incarnation', 'worker', 'foreign message'])(
    'does not follow a stale first reply (%s)', async (reason) => {
      await mount();
      await next();
      await next(true);
      const stale = reason === 'wrong id' ? display(gamma) :
        reason === 'new incarnation' ? display({ ...beta, created_at: beta.created_at + 1 }) :
        reason === 'worker' ? display({ ...beta, parent_id: alpha.id }) :
        { ...display(beta), messages: display(gamma).messages };
      await finish(beta, reason === 'failure' ? 'fail' : stale);
      expect(loads()).toEqual([beta.id]);
      expect(active()).toBe('Alpha');
      expect(composer().value).toBe('A draft');
    });

  it('keeps the last confirmed tab and draft if a later hop fails', async () => {
    await mount();
    await next();
    await next();
    await finish(beta);
    await digit(4);
    await finish(gamma, 'fail');
    expect(active()).toBe('Beta');
    expect(composer().value).toBe('B draft');
    expect(loads()).toEqual([beta.id, gamma.id]);
  });
});

describe('queued Inbox tab navigation', () => {
  const view = () => loadPreferences().activeTabId;
  const hide = (...ids: string[]) => localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ hidden: ids }));
  async function inbox() {
    const openTabs = [alpha, beta, alpha, gamma].map((row, i) => ({ id: 'view-' + i, sessionId: row.id }));
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
      openTabs, activeTabId: 'view-0', interfaceLayout: 'inbox',
    }));
    saveDrafts({ [draftStorageKey(alpha.id)]: 'A draft' });
    await act(async () => root.render(createElement(App)));
    await act(async () => { composer().focus(); });
    expect(view()).toBe('view-0');
  }

  it('translates a queued fixed digit against its original slot and cycles around a hole', async () => {
    await inbox();
    hide(beta.id);
    await digit(4);
    await digit(3);
    await previous();
    await next();
    expect(loads()).toEqual([gamma.id]);
    await finish(gamma);
    expect(view()).toBe('view-2');
    await finish(alpha);
    expect(view()).toBe('view-2');
    expect(document.activeElement).toBe(composer());
    expect(composer().value).toBe('A draft');
  });

  it('cancels an unavailable follow-up without turning it into a different view', async () => {
    await inbox();
    await digit(4);
    await digit(2);
    hide(beta.id);
    await finish(gamma);
    expect(view()).toBe('view-3');
    expect(loads()).toEqual([gamma.id]);
  });

  it('leaves the original draft and tab active if the incoming chat was hidden during its load', async () => {
    await inbox();
    await digit(2);
    hide(beta.id);
    await finish(beta);
    expect(view()).toBe('view-0');
    expect(composer().value).toBe('A draft');
    expect(loads()).toEqual([beta.id]);
  });
});
