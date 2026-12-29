// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent } from '../contract';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';
import { draftForSessionId, draftStorageKey, loadDrafts, saveDrafts } from '../lib/drafts';
import { assistantMessage, MESSAGE_ID, MESSAGE_ID_2, NOW, session, SESSION_ID_2, snapshot, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
const events = vi.hoisted(() => ({ receive: null as null | ((event: { payload: AgentEvent }) => void) }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, callback: typeof events.receive) => {
    if (name === 'agent-event') events.receive = callback;
    return () => { if (events.receive === callback) events.receive = null; };
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const here = '/work/local';
const away = '/work/other';
const current = session({ title: 'Current' });
const next = session({ id: SESSION_ID_2, title: 'New label', updated_at: NOW });
const recent = { ...next, workspace_path: here, title: 'Stale label', updated_at: NOW - 1 };
const projects = [here, away].map((path) => ({ path, name: path.slice(6), session_count: 2, updated_at: NOW }));
const remote = { ...recent, workspace_path: away, title: 'Remote label' };
const rows = () => [...document.querySelectorAll<HTMLElement>('[data-mention-kind="session"]')];
const chips = () => [...document.querySelectorAll<HTMLButtonElement>('.turn-session-link,.md-session-link')];
const prompt = () => document.querySelector<HTMLTextAreaElement>('.composer-input')!;
const calls = (cmd: string) => invoke.mock.calls.filter(([name]) => cmd === name).map(([, args]) => args);
const type = (value: string) => act(async () => {
  prompt().focus();
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(prompt(), value);
  prompt().dispatchEvent(new Event('input', { bubbles: true }));
});

let root: Root;
let host: HTMLDivElement;
const lookup = vi.fn();
const opened = vi.fn();
const clipboard = Object.getOwnPropertyDescriptor(navigator, 'clipboard');
const command = Object.getOwnPropertyDescriptor(document, 'execCommand');
const writeText = vi.fn();
const exec = vi.fn();
async function render(
  rows = [current, next], sessions = [recent], mention = next.id, mixed = false,
  example?: { question: string; answer: string; count: number },
) {
  const token = '@session:' + mention;
  const reply = mixed
    ? [mention, mention.toUpperCase(), token, '`' + mention + '`', '`' + token + '`', '`cli ' + mention + '`'].join('\n\n')
    : 'See **' + token + '**';
  invoke.mockImplementation(async (name: string) => {
    switch (name) {
      case 'bootstrap': return snapshot({
        workspace_path: here, session: current, sessions: rows,
        messages: [
          userMessage(MESSAGE_ID, example?.question ?? 'Review ' + token),
          assistantMessage(MESSAGE_ID_2, [{ type: 'text', text: example?.answer ?? reply }]),
        ],
      });
      case 'get_home_overview': return { workspace_path: here, projects, sessions };
      case 'get_session_archives': return {};
      case 'closed_chat_owners': return lookup();
      case 'open_session_anywhere': return opened();
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'pending_questions': case 'pending_secret_requests':
      case 'list_empty_sessions': return [];
      default: throw new Error('Unexpected IPC ' + name);
    }
  });
  await act(async () => root.render(createElement(App)));
  expect(chips()).toHaveLength(example?.count ?? (mixed ? 6 : 2));
  expect(calls('closed_chat_owners')).toEqual([]);
}

beforeEach(() => {
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  localStorage.clear();
  invoke.mockReset();
  writeText.mockReset().mockResolvedValue(undefined);
  exec.mockReset().mockReturnValue(true);
  Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
  Object.defineProperty(document, 'execCommand', { value: exec, configurable: true });
  lookup.mockReset();
  opened.mockReset();
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  vi.useRealTimers();
  host.remove();
  if (clipboard) Object.defineProperty(navigator, 'clipboard', clipboard);
  else Reflect.deleteProperty(navigator, 'clipboard');
  if (command) Object.defineProperty(document, 'execCommand', command);
  else Reflect.deleteProperty(document, 'execCommand');
  vi.unstubAllGlobals();
  localStorage.clear();
  expect(invoke.mock.calls.filter(([name]) => ['send_prompt', 'new_session', 'delete_session'].includes(name))).toEqual([]);
});

const chipMenu = () => document.querySelector<HTMLElement>('[data-context-menu="context-menu-session-chip"]');
const actions = () => [...chipMenu()?.querySelectorAll('button') ?? []].map((b) => b.dataset.menuItem);
const choose = (action: string) => act(async () => {
  const button = chipMenu()?.querySelector<HTMLButtonElement>('[data-menu-item="session-chip-' + action + '"]');
  expect(button).toBeTruthy();
  button!.click();
});
const openMenu = (anchor: HTMLButtonElement, key?: string) => act(async () => {
  if (key) {
    anchor.focus();
    anchor.dispatchEvent(new KeyboardEvent('keydown', { key, shiftKey: key === 'F10', bubbles: true, cancelable: true }));
  } else {
    anchor.querySelector('span')!.dispatchEvent(new MouseEvent('contextmenu', {
      bubbles: true, cancelable: true, button: 2, clientX: 91, clientY: 122,
    }));
  }
});

const card = () => document.querySelector<HTMLElement>('.session-chip-preview');
const tick = (ms = 350) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
function previewSurface() {
  vi.useFakeTimers({ toFake: ['Date', 'clearTimeout', 'setTimeout'] });
  vi.setSystemTime(NOW + 120_000);
  const viewport = host.querySelector<HTMLElement>('.workbench-scroll')!;
  viewport.getBoundingClientRect = () => new DOMRect(0, 0, 400, 360);
  for (const chip of chips()) chip.getBoundingClientRect = () => new DOMRect(20, 60, 90, 20);
  act(() => viewport.focus());
  return viewport;
}
const hover = (button: HTMLButtonElement, leave = false) => act(() => {
  button.querySelector('span')!.dispatchEvent(new MouseEvent(leave ? 'pointerout' : 'pointerover', {
    cancelable: true, bubbles: true,
  }));
});

it('previews only loaded metadata after dwell, transfers between prompt and reply, and preserves Copy title', async () => {
  const title = 'Résumé 東京 ' + 'Test '.repeat(16) + 'last line';
  await render([current, { ...next, title }]);
  const viewport = previewSurface();
  const [question, answer] = chips();
  const labels = chips().map(chip => chip.title);
  expect(chips().map(chip => chip.getAttribute('tabindex'))).toEqual(['0', '0']);
  const before = invoke.mock.calls.length;
  hover(question);
  await tick(349);
  expect(card()).toBeNull();
  await tick(1);
  expect(card()?.textContent).toContain(title);
  expect(card()?.textContent).toContain('Updated 2m ago');
  expect(card()?.textContent).toContain('22222222…2222');
  expect(card()?.textContent).not.toContain(here);
  expect(card()?.textContent).not.toContain(next.id);
  expect(card()?.getAttribute('role')).toBe('tooltip');
  expect(card()?.querySelector('button, a, [tabindex]')).toBeNull();
  expect(question.title).toBe('');
  expect(question.getAttribute('aria-describedby')).toBe(card()?.id);
  expect(document.activeElement).toBe(viewport);
  hover(question, true);
  expect(card()).toBeNull();
  expect(question.title).toBe(labels[0]);
  await tick(300);
  hover(answer);
  expect(card()?.textContent).toContain(title);
  expect(answer.getAttribute('aria-describedby')).toBe(card()?.id);
  expect(invoke.mock.calls).toHaveLength(before);
  await openMenu(answer);
  expect(card()).toBeNull();
  expect(chips().map(chip => chip.title)).toEqual(labels);
  await choose('copy-title');
  expect(writeText).toHaveBeenCalledExactlyOnceWith(title);
});

it('dismisses keyboard previews on Escape without trapping focus or leaving a native hint detached', async () => {
  await render();
  const viewport = previewSurface();
  const [chip] = chips();
  const initial = chip.title;
  act(() => chip.focus());
  await tick();
  expect(card()?.textContent).toContain(next.title);
  const key = (key: string) => {
    const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true });
    act(() => { chip.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  expect(key('Escape')).toBe(true);
  expect(document.activeElement).toBe(chip);
  expect(card()).toBeNull();
  expect(chip.title).toBe(initial);
  expect(chip.hasAttribute('aria-describedby')).toBe(false);
  act(() => { viewport.focus(); chip.focus(); });
  await tick();
  expect(card()).not.toBeNull();
  expect(key('Tab')).toBe(false);
  expect(card()).toBeNull();
  expect(calls('open_session_anywhere')).toEqual([]);
  expect(writeText).not.toHaveBeenCalled();
});

it('keeps prompt, bare, case-varied, explicit and code labels current through a delayed older rename', async () => {
  const row = { ...next, id: 'abcdabdd-abcd-4abc-9abc-a1b2c3d4e5f6' };
  await render([current, row], [], row.id, true);
  const rename = (title: string, at: number) => act(async () => events.receive!({ payload: {
    type: 'session_updated', session_id: row.id, title, updated_at: NOW + at,
  } }));
  await rename('Fresh title', 5);
  expect(chips().map(chip => chip.textContent)).toEqual(Array(6).fill('Fresh title'));
  await rename('Earlier title', 3);
  expect(chips().map(chip => chip.textContent)).toEqual(Array(6).fill('Fresh title'));
  expect(host.textContent).toContain('cli ' + row.id);
  previewSurface();
  await openMenu(chips()[5]);
  const refreshes = calls('get_home_overview').length;
  await rename('Earlier than that', 1);
  expect(calls('get_home_overview')).toHaveLength(refreshes);
  await choose('copy-title');
  expect(writeText).toHaveBeenCalledExactlyOnceWith('Fresh title');
  await openMenu(chips()[5], 'F10');
  expect(actions()).toContain('session-chip-copy-title');
  await rename('Changed again', 8);
  expect(chipMenu()).toBeNull();
  expect(writeText).toHaveBeenCalledTimes(1);
  expect(document.activeElement).toBe(host.querySelector('.workbench-scroll'));
  expect(calls('open_session_anywhere')).toEqual([]);
  expect(calls('closed_chat_owners')).toEqual([]);
});

it('keeps keyboard focus on the same occurrence of a renamed chat without reopening its preview or following it', async () => {
  await render([current, next], [], next.id, true);
  const viewport = previewSurface();
  viewport.scrollTop = 253;
  const rect = vi.spyOn(HTMLButtonElement.prototype, 'getBoundingClientRect').mockReturnValue(new DOMRect(20, 60, 90, 20));
  try {
    const original = chips()[4];
    act(() => original.focus());
    expect(document.activeElement).toBe(original);
    await tick();
    expect(card()).not.toBeNull();
    // Simulate WebKit clamping to zero as the old nodes are removed.
    const body = original.closest('.md-body')!;
    const html = Object.getOwnPropertyDescriptor(Element.prototype, 'innerHTML')!;
    let clamped = false;
    Object.defineProperty(body, 'innerHTML', {
      configurable: true, get: html.get, set(value) {
        html.set!.call(body, value);
        viewport.scrollTop = 0;
        clamped = true;
      },
    });
    await act(async () => events.receive!({ payload: {
      type: 'session_updated', session_id: next.id, title: 'Renamed', updated_at: NOW + 5,
    } }));
    expect(clamped).toBe(true);
    expect(chips()[4].textContent).toBe('Renamed');
    expect(document.activeElement).toBe(chips()[4]);
    expect(viewport.scrollTop).toBe(253);
    await tick();
    expect(card()).toBeNull();
    expect(calls('closed_chat_owners')).toEqual([]);
    expect(calls('open_session_anywhere')).toEqual([]);
  } finally {
    rect.mockRestore();
  }
});

it.each(['held Space', 'selection', 'editor', 'changed address', 'clipped', 'unsafe title'])(
  'never transfers focus or a pending action on rename with %s', async reason => {
    await render([current, next], [], next.id, true);
    previewSurface();
    const top = reason === 'clipped' ? 400 : 60;
    const rect = vi.spyOn(HTMLButtonElement.prototype, 'getBoundingClientRect').mockReturnValue(new DOMRect(20, top, 90, 20));
    try {
      const original = chips()[3];
      act(() => original.focus());
      expect(document.activeElement).toBe(original);
      if (reason === 'held Space') act(() => {
        original.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', bubbles: true, cancelable: true }));
      });
      if (reason === 'selection') document.getSelection()!.selectAllChildren(original);
      if (reason === 'editor') act(() => prompt().focus());
      if (reason === 'changed address') original.dataset.sessionId = current.id;
      await act(async () => events.receive!({ payload: {
        type: 'session_updated', session_id: next.id, title: reason === 'unsafe title' ? 'Bad\u202e' : 'Renamed',
        updated_at: NOW + 5,
      } }));
      expect(original.isConnected).toBe(false);
      expect(document.activeElement?.matches('.session-link')).toBe(false);
      if (reason === 'editor') expect(document.activeElement).toBe(prompt());
      expect(calls('closed_chat_owners')).toEqual([]);
      expect(calls('open_session_anywhere')).toEqual([]);
    } finally {
      document.getSelection()?.removeAllRanges();
      rect.mockRestore();
    }
  },
);

it.each([100, 350])('drops a preview on a native rename after %i ms even if its visible prefix stays identical', async delay => {
  const prefix = 'An extended description '.repeat(3);
  await render([current, { ...next, title: prefix + 'First' }]);
  previewSurface();
  const [anchor] = chips();
  const original = anchor.textContent;
  hover(anchor);
  await tick(delay);
  if (delay === 350) expect(card()?.textContent).toContain('First');
  await act(async () => events.receive!({ payload: {
    type: 'session_updated', session_id: next.id, title: prefix + 'Second', updated_at: NOW + 100,
  } }));
  await tick(500);
  expect(card()).toBeNull();
  const [replacement] = chips();
  expect(replacement.textContent).toBe(original);
  hover(replacement);
  await tick();
  expect(card()?.textContent).toContain('Second');
  expect(card()?.textContent).not.toContain('First');
  expect(calls('open_session_anywhere')).toEqual([]);
  expect(calls('closed_chat_owners')).toEqual([]);
});

it.each(['renamed', 'changed address', 'scrolled', 'archived', 'hidden', 'detached', 'covered'])(
  'retires a shown preview when the chip is %s', async reason => {
    await render();
    const viewport = previewSurface();
    const chip = chips()[1];
    hover(chip);
    await tick();
    expect(card()?.textContent).toContain(next.title);
    await act(async () => {
      if (reason === 'renamed') chip.firstElementChild!.firstChild!.textContent = 'Changed name';
      if (reason === 'changed address') chip.dataset.sessionId = current.id;
      if (reason === 'scrolled') viewport.dispatchEvent(new Event('scroll'));
      if (reason === 'archived' || reason === 'hidden') {
        localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ [reason]: [next.id] }));
        window.dispatchEvent(new StorageEvent('storage', { key: SESSION_STATE_STORAGE_KEY }));
      }
      if (reason === 'detached') chip.remove();
      if (reason === 'covered') viewport.setAttribute('inert', '');
    });
    expect(card()).toBeNull();
    expect(chip.hasAttribute('aria-describedby')).toBe(false);
    if (reason === 'renamed') expect(chip.title).not.toContain(next.title);
    await tick(600);
    expect(card()).toBeNull();
    expect(calls('open_session_anywhere')).toEqual([]);
    expect(calls('closed_chat_owners')).toEqual([]);
  },
);

it.each(['unknown', 'remote', 'child', 'ambiguous', 'clipped', 'copied', 'unsafe', 'hidden while pending'])(
  'never opens a preview or looks up a %s chip', async reason => {
    const row = { ...next, parent_id: reason === 'child' ? current.id : null,
      title: reason === 'unsafe' ? 'avoid\u202e controls' : next.title };
    await render(['unknown', 'remote'].includes(reason) ? [current] :
      reason === 'ambiguous' ? [current, row, row] : [current, row], reason === 'remote' ? [remote] : []);
    previewSurface();
    const [chip] = chips();
    const clone = chip.cloneNode(true) as HTMLButtonElement;
    clone.getBoundingClientRect = chip.getBoundingClientRect;
    if (reason === 'clipped') chip.getBoundingClientRect = () => new DOMRect(0, 400, 40, 20);
    if (reason === 'copied') chip.after(clone);
    hover(reason === 'copied' ? clone : chip);
    if (reason === 'hidden while pending') {
      localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ hidden: [next.id] }));
    }
    await tick(500);
    expect(card()).toBeNull();
    expect(calls('open_session_anywhere')).toEqual([]);
    expect(calls('closed_chat_owners')).toEqual([]);
    expect(writeText).not.toHaveBeenCalled();
  },
);

it('offers exact ID and full title from the named chat on both kinds of chip without loading any chat', async () => {
  const title = '  Tokyo 東京  •  ' + 'résumé '.repeat(12) + 'End  ';
  await render([current, { ...next, title }]);
  await type('Unsent text stays here');
  const [question, answer] = chips();
  for (const button of [question, answer]) {
    expect(button.getAttribute('aria-keyshortcuts')).toBe('Shift+F10');
    expect(button.textContent).not.toContain('End');
  }
  await openMenu(question);
  expect(actions()).toEqual(['session-chip-open', 'session-chip-copy-id', 'session-chip-copy-title']);
  expect(chipMenu()?.textContent).not.toContain(next.id);
  expect(chipMenu()?.textContent).not.toContain('Tokyo');
  expect(writeText).not.toHaveBeenCalled();
  await choose('copy-id');
  expect(writeText).toHaveBeenCalledExactlyOnceWith(next.id);
  expect(document.activeElement).toBe(question);
  await openMenu(answer, 'F10');
  await choose('copy-title');
  expect(writeText.mock.calls).toEqual([[next.id], [title.trim()]]);
  expect(document.activeElement).toBe(answer);
  expect(chipMenu()).toBeNull();
  expect(prompt().value).toBe('Unsent text stays here');
  expect(calls('open_session_anywhere')).toEqual([]);
  expect(calls('closed_chat_owners')).toEqual([]);
});

it('offers copy only for the current chat', async () => {
  await render([current], [], current.id);
  await openMenu(chips()[0], 'ContextMenu');
  expect(actions()).toEqual(['session-chip-copy-id', 'session-chip-copy-title']);
  await choose('copy-title');
  expect(writeText).toHaveBeenCalledExactlyOnceWith(current.title);
  expect(calls('open_session_anywhere')).toEqual([]);
});

it('resolves an unknown target only on explicit Open and uses the normal protected opener', async () => {
  await render([current], []);
  await openMenu(chips()[1]);
  expect(actions()).toEqual(['session-chip-open']);
  expect(calls('closed_chat_owners')).toEqual([]);
  lookup.mockReturnValueOnce([{ id: next.id, created_at: next.created_at, workspace_path: away }]);
  opened.mockReturnValueOnce(snapshot({ workspace_path: away, session: remote, sessions: [remote] }));
  await choose('open');
  expect(calls('closed_chat_owners')).toEqual([{ sessionIds: [next.id] }]);
  expect(calls('open_session_anywhere')).toEqual([{
    sessionId: next.id, expectedWorkspace: away, expectedCreatedAt: next.created_at,
  }]);
  expect(writeText).not.toHaveBeenCalled();
});

it('checks exact destination metadata on an explicitly opened cross-project reference', async () => {
  await render([current], [remote]);
  await openMenu(chips()[0], 'F10');
  await choose('copy-title');
  expect(writeText).toHaveBeenCalledExactlyOnceWith(remote.title);
  opened.mockReturnValueOnce(snapshot({ workspace_path: away, session: remote, sessions: [remote] }));
  await openMenu(chips()[1], 'ContextMenu');
  await choose('open');
  expect(calls('closed_chat_owners')).toEqual([]);
  expect(calls('open_session_anywhere')).toEqual([{
    sessionId: remote.id, expectedWorkspace: away, expectedCreatedAt: remote.created_at,
  }]);
});

it.each([' ', 'line\nbreak', 'text\u202Ereversed', 'a'.repeat(121)])(
  'does not offer title copy for blank, unsafe or malformed titles (%#)', async (title) => {
    await render([current, { ...next, title }], []);
    await openMenu(chips()[0]);
    expect(actions()).toEqual(['session-chip-open', 'session-chip-copy-id']);
    await choose('copy-id');
    expect(writeText).toHaveBeenCalledExactlyOnceWith(next.id);
  },
);

it.each(['archived', 'hidden', 'child', 'ambiguous', 'reused'])(
  'does not disclose metadata or activate an unavailable %s chip', async (reason) => {
    if (reason === 'archived' || reason === 'hidden') {
      localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ [reason]: [next.id] }));
    }
    const row = reason === 'child' ? { ...next, parent_id: current.id } : next;
    await render([current, row], reason === 'ambiguous' ? [remote]
      : reason === 'reused' ? [{ ...recent, created_at: recent.created_at + 1 }] : []);
    for (const anchor of chips()) {
      expect(anchor.textContent).not.toContain(next.title);
      await openMenu(anchor, 'F10');
      expect(chipMenu()).toBeNull();
      await openMenu(anchor);
      expect(chipMenu()).toBeNull();
    }
    expect(writeText).not.toHaveBeenCalled();
    expect(calls('open_session_anywhere')).toEqual([]);
    expect(calls('closed_chat_owners')).toEqual([]);
  },
);

it('rejects cloned or reassigned chips even with identical visible names', async () => {
  const second = { ...next, id: '3'.repeat(8) + '-3333-4333-8333-' + '3'.repeat(12) };
  await render([current, next, second], []);
  for (const anchor of chips()) {
    const clone = anchor.cloneNode(true) as HTMLButtonElement;
    anchor.after(clone);
    await openMenu(clone);
    expect(chipMenu()).toBeNull();
    await act(async () => clone.click());
    clone.remove();
    await openMenu(anchor, 'F10');
    anchor.dataset.sessionId = second.id;
    anchor.dataset.sessionRaw = '@session:' + second.id;
    await choose('copy-id');
    await openMenu(anchor);
    expect(chipMenu()).toBeNull();
    await act(async () => anchor.click());
  }
  expect(writeText).not.toHaveBeenCalled();
  expect(calls('open_session_anywhere')).toEqual([]);
  expect(calls('closed_chat_owners')).toEqual([]);
});

it.each(['copy-id', 'copy-title', 'open'])('rechecks local visibility before %s when hidden from another window', async (action) => {
  await render();
  await openMenu(chips()[0]);
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ hidden: [next.id] }));
  await choose(action);
  expect(writeText).not.toHaveBeenCalled();
  expect(calls('open_session_anywhere')).toEqual([]);
  expect(calls('closed_chat_owners')).toEqual([]);
});

it('restores only the original chip after a focused native selection fallback', async () => {
  await render();
  const anchor = chips()[1];
  writeText.mockRejectedValueOnce(new Error('denied'));
  await openMenu(anchor);
  await choose('copy-title');
  expect(writeText).toHaveBeenCalledExactlyOnceWith(next.title);
  expect(exec).toHaveBeenCalledExactlyOnceWith('copy');
  expect(document.activeElement).toBe(anchor);
  expect(document.querySelector('body > textarea')).toBeNull();
});

it.each(['typing', 'hidden', 'renamed', 'unmounted'])('retires a deferred fallback after %s', async (reason) => {
  await render();
  let reject!: (reason: Error) => void;
  writeText.mockReturnValueOnce(new Promise<void>((_, fail) => { reject = fail; }));
  const anchor = chips()[1];
  await openMenu(anchor, 'F10');
  await choose('copy-id');
  expect(writeText).toHaveBeenCalledExactlyOnceWith(next.id);
  if (reason === 'typing') await type('Focus moved');
  if (reason === 'hidden') localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ archived: [next.id] }));
  if (reason === 'renamed') anchor.title = 'No longer current';
  if (reason === 'unmounted') {
    act(() => root.unmount());
    root = createRoot(host);
  }
  await act(async () => reject(new Error('denied')));
  expect(exec).not.toHaveBeenCalled();
  if (reason === 'typing') {
    expect(document.activeElement).toBe(prompt());
    expect(prompt().value).toBe('Focus moved');
  }
});

it('shows one current mention in the picker, names the overflow control and connects the empty state', async () => {
  await render([current, next], [recent, recent]);
  expect(chips().map((node) => node.textContent)).toEqual([next.title, next.title]);
  expect(chips()[0].getAttribute('aria-label')).toContain('local');
  expect(document.querySelector('.session-row-actions[aria-label="Session actions for New label"]')).not.toBeNull();
  await type('@');
  expect(rows()).toHaveLength(1);
  const row = rows()[0];
  expect(row.textContent).toContain(next.title);
  expect([row.getAttribute('aria-posinset'), row.getAttribute('aria-setsize')]).toEqual(['1', '1']);
  expect(prompt().getAttribute('aria-activedescendant')).toBe(row.id);
  await type('@zzzzzz');
  expect(rows()).toHaveLength(0);
  expect(prompt().getAttribute('aria-activedescendant')).toBeNull();
  expect(document.getElementById(prompt().getAttribute('aria-describedby')!)?.textContent).toMatch(/No matching/);
  await type('@new');
  expect(prompt().getAttribute('aria-describedby')).toBeNull();
  await act(async () => { rows()[0].click(); });
  expect(prompt().value).toBe('@session:' + next.id + ' ');
  expect(calls('open_session_anywhere')).toEqual([]);
});

it('binds both the destination workspace and creation time when opening a rendered chip', async () => {
  await render([current], [remote]);
  expect(chips().map((node) => node.textContent)).toEqual([remote.title, remote.title]);
  opened.mockReturnValueOnce(snapshot({ workspace_path: away, session: remote, sessions: [remote] }));
  await act(async () => chips()[1].click());
  expect(calls('closed_chat_owners')).toEqual([]);
  expect(calls('open_session_anywhere')).toEqual([{
    sessionId: next.id, expectedWorkspace: away, expectedCreatedAt: next.created_at,
  }]);
});

it('never exposes a conflicting project title or opens an ambiguous session', async () => {
  await render([current, next], [remote]);
  expect(chips().map((node) => node.textContent)).toEqual(['Session 22222222', 'Session 22222222']);
  await type('@');
  expect(rows()).toHaveLength(0);
  await type('Keep this prompt');
  await act(async () => chips()[0].click());
  expect(calls('closed_chat_owners')).toEqual([]);
  expect(calls('open_session_anywhere')).toEqual([]);
  expect(prompt().value).toBe('Keep this prompt');
});

it('resolves only an activated unknown ID and refuses an invalid receipt or a moved destination', async () => {
  await render([current], []);
  await type('Preserve this draft');
  const receipt = { id: next.id, created_at: next.created_at, workspace_path: away };
  lookup.mockReturnValueOnce([receipt, receipt]).mockReturnValueOnce([receipt]);
  await act(async () => chips()[0].click());
  expect(calls('closed_chat_owners')).toEqual([{ sessionIds: [next.id] }]);
  expect(calls('open_session_anywhere')).toEqual([]);
  opened.mockReturnValueOnce(snapshot({ workspace_path: here, session: next, sessions: [next] }));
  await act(async () => chips()[1].click());
  expect(calls('open_session_anywhere')).toEqual([{
    sessionId: next.id, expectedWorkspace: away, expectedCreatedAt: next.created_at,
  }]);
  expect(chips()).toHaveLength(2);
  expect(prompt().value).toBe('Preserve this draft');
});

it('does not switch chats when a deferred owner lookup outlives the window', async () => {
  let finish!: (value: unknown) => void;
  lookup.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await render([current], []);
  await act(async () => chips()[1].click());
  expect(calls('closed_chat_owners')).toEqual([{ sessionIds: [next.id] }]);
  act(() => root.unmount());
  root = createRoot(host);
  await act(async () => finish([{ id: next.id, created_at: next.created_at, workspace_path: away }]));
  expect(calls('open_session_anywhere')).toEqual([]);
});

async function publishVisibility(kind: 'hidden' | 'archived', id: string | null) {
  await act(async () => {
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ [kind]: id ? [id] : [] }));
    window.dispatchEvent(new StorageEvent('storage', { key: SESSION_STATE_STORAGE_KEY }));
  });
}

it.each(['archived', 'hidden'] as const)('rechecks %s in the saved history when activating a rendered chip', async kind => {
  await render([current, next], [recent], next.id, true);
  await type('My draft');
  await publishVisibility(kind, next.id);
  const visible = chips();
  expect(visible).toHaveLength(6);
  for (const chip of visible) await act(async () => chip.click());
  expect(calls('closed_chat_owners')).toEqual([]);
  expect(calls('open_session_anywhere')).toEqual([]);
  expect(prompt().value).toBe('My draft');
  await publishVisibility(kind, null);
  opened.mockReturnValueOnce(snapshot({ workspace_path: here, session: next, sessions: [current, next] }));
  await act(async () => chips()[0].click());
  expect(calls('open_session_anywhere')).toEqual([{
    sessionId: next.id, expectedWorkspace: here, expectedCreatedAt: next.created_at,
  }]);
});

it('refuses an ambiguous saved state and a late exclusion during an explicit lookup', async () => {
  let finish!: (value: unknown) => void;
  lookup.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await render([current], []);
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, 'not json');
  await act(async () => chips()[0].click());
  expect(calls('closed_chat_owners')).toEqual([]);
  await publishVisibility('hidden', null);
  await act(async () => chips()[1].click());
  expect(calls('closed_chat_owners')).toEqual([{ sessionIds: [next.id] }]);
  await publishVisibility('hidden', next.id);
  await act(async () => finish([{ id: next.id, workspace_path: away, created_at: next.created_at }]));
  expect(calls('open_session_anywhere')).toEqual([]);
  expect(chips()).toHaveLength(2);
  expect(prompt().disabled).toBe(false);
});

it('preserves the current approval while opening a reference and never follows it twice', async () => {
  let finish!: (value: unknown) => void;
  opened.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  saveDrafts({ [draftStorageKey(next.id)]: 'Saved target' });
  await render();
  const original = invoke.getMockImplementation()!;
  const open = snapshot({ workspace_path: here, session: next, sessions: [next, current] });
  invoke.mockImplementation(async (name, args) => name === 'bootstrap' ? open : original(name, args));
  await type('Source draft');
  await act(async () => chips()[1].click());
  const request = { id: 'approval', action: 'edit' as const, session_id: current.id, target: 'main.rs' };
  await act(async () => events.receive!({ payload: { type: 'permission_requested', request } }));
  const modal = host.querySelector('.permission-dialog');
  expect(modal).not.toBeNull();
  await act(async () => finish(open));
  expect(host.querySelector('.permission-dialog')).toBe(modal);
  expect(prompt().value).toBe('Source draft');
  expect(prompt().readOnly).toBe(true);
  await act(async () => chips()[1].click());
  expect(calls('bootstrap')).toHaveLength(1);
  await act(async () => events.receive!({ payload: {
    type: 'permission_resolved', request_id: request.id, decision: 'deny',
  } }));
  expect(calls('bootstrap')).toHaveLength(2);
  expect(calls('open_session_anywhere')).toHaveLength(1);
  expect(calls('reply_permission')).toEqual([]);
  expect(prompt().value).toBe('Saved target');
  expect(prompt().readOnly).toBe(false);
  expect(draftForSessionId(loadDrafts(), current.id)).toBe('Source draft');
});

it('keeps each draft with its owner if an archive arrives after the native display switch', async () => {
  let finish!: (value: unknown) => void;
  opened.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  saveDrafts({ [draftStorageKey(next.id)]: 'Already saved at destination' });
  await render();
  await type('Stay here');
  await act(async () => chips()[0].click());
  expect(calls('open_session_anywhere')).toHaveLength(1);
  expect(prompt().readOnly).toBe(true);
  expect(prompt().value).toBe('Stay here');
  await type('Late draft edit');
  await act(async () => chips()[1].click());
  await publishVisibility('archived', next.id);
  await act(async () => finish(snapshot({ workspace_path: here, session: next, sessions: [next] })));
  expect(chips()).toHaveLength(0);
  expect(prompt().disabled).toBe(false);
  expect(prompt().readOnly).toBe(false);
  expect(prompt().value).toBe('Already saved at destination');
  expect(draftForSessionId(loadDrafts(), current.id)).toBe('Stay here');
  expect(JSON.parse(localStorage.getItem(SESSION_STATE_STORAGE_KEY)!).archived).toEqual([next.id]);
  expect(calls('set_session_archived')).toEqual([]);
  expect(calls('open_session_anywhere')).toHaveLength(1);
});

it('leaves a private unsaved question untouched instead of switching chats', async () => {
  await render();
  await type('/btw unfinished question');
  await act(async () => chips()[0].click());
  expect(calls('open_session_anywhere')).toEqual([]);
  expect(prompt().value).toBe('/btw unfinished question');
  expect(draftForSessionId(loadDrafts(), current.id)).toBe('');
});

it('uses the short ID for an unsafe title but only opens the exact reviewed target', async () => {
  const unsafe = { ...next, title: 'Name\u202e changed' };
  await render([current, unsafe], []);
  for (const chip of chips()) {
    expect(chip.textContent).toBe('Session 22222222');
    expect(chip.title).toBe('Open session: Session 22222222 · local');
    expect(chip.getAttribute('aria-label')).not.toContain('Name');
    await openMenu(chip);
    expect(actions()).toEqual(['session-chip-open', 'session-chip-copy-id']);
    await choose('copy-id');
  }
  opened.mockReturnValueOnce(snapshot({ workspace_path: here, session: unsafe, sessions: [unsafe] }));
  await act(async () => chips()[1].click());
  expect(calls('open_session_anywhere')).toEqual([{
    sessionId: unsafe.id, expectedWorkspace: here, expectedCreatedAt: unsafe.created_at,
  }]);
});

it('labels only the exact live chat in a mixed reply and opens the renamed destination', async () => {
  const archived = session({ id: '33333333-3333-4333-8333-333333333333', title: 'Old work' });
  const unknown = '22222222-2222-4222-8222-444444444444';
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ archived: [archived.id] }));
  const command = 'opencode --session ' + next.id;
  await render([current, next, archived], [], next.id, false, {
    question: 'Which sessions touched the parser?',
    answer: [
      'This continues ' + next.id + ', not ' + current.id + '.',
      '',
      '- archived ' + archived.id,
      '- unknown @session:' + unknown,
      '',
      'Run `' + command + '` or open `' + next.id + '`.',
    ].join('\n'),
    count: 3,
  });
  const review = (title: string) => {
    const text = host.querySelector('.turn-feed .md-body')!.textContent;
    expect(text).toContain('This continues ' + title + ', not ' + current.id + '.');
    expect(text).toContain('archived ' + archived.id);
    expect(text).not.toContain(archived.title);
    expect(text).toContain('Run ' + command + ' or open ' + title + '.');
    expect(chips().map(chip => chip.textContent)).toEqual([title, unknown, title]);
    expect(chips().map(chip => chip.dataset.sessionRaw)).toEqual([
      next.id, '@session:' + unknown, '`' + next.id + '`',
    ]);
    expect(chips()[1].title).toContain(unknown);
    expect(calls('open_session_anywhere')).toEqual([]);
    expect(calls('closed_chat_owners')).toEqual([]);
  };
  review(next.title);
  const first = chips()[0];
  const renamed = { ...next, title: 'Reconnect retries', updated_at: NOW + 3 };
  await act(async () => events.receive!({ payload: {
    type: 'session_updated', session_id: next.id, title: renamed.title, updated_at: renamed.updated_at,
  } }));
  await act(async () => first.click());
  review(renamed.title);
  opened.mockReturnValueOnce(snapshot({
    workspace_path: here, session: renamed, sessions: [current, renamed],
    messages: [userMessage(MESSAGE_ID, 'Why is reconnect flaky?', NOW, next.id)],
  }));
  const link = chips()[0];
  act(() => link.focus());
  expect(document.activeElement).toBe(link);
  // An offscreen occurrence cannot activate. jsdom has no layout, so
  // give the replacement its visible bounds only after that check.
  await act(async () => link.click());
  review(renamed.title);
  previewSurface();
  act(() => link.focus());
  await act(async () => link.click());
  expect(calls('open_session_anywhere')).toEqual([{
    sessionId: next.id, expectedWorkspace: here, expectedCreatedAt: next.created_at,
  }]);
  expect(calls('closed_chat_owners')).toEqual([]);
  expect(host.textContent).toContain('Why is reconnect flaky?');
});


it('keeps two unknown IDs with the same prefix distinct and looks up only the chosen one', async () => {
  const other = '22222222-2222-4222-8222-333333333333';
  await render([current], [], next.id, false, {
    question: 'Review @session:' + next.id,
    answer: 'Compare @session:' + other + ' with @session:' + next.id + '.',
    count: 3,
  });
  const [promptChip, first, second] = chips();
  for (const [index, chip] of chips().entries()) {
    const id = [next.id, other, next.id][index];
    expect(chip.textContent).toBe(id);
    expect(chip.classList.contains('session-link-id')).toBe(true);
    expect(chip.getAttribute('aria-label')).toContain(id);
    expect(chip.dataset.sessionRaw).toBe('@session:' + id);
  }
  await openMenu(promptChip);
  expect(actions()).toEqual(['session-chip-open']);
  expect(calls('closed_chat_owners')).toEqual([]);
  await act(async () => {
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
  });
  await openMenu(first);
  lookup.mockReturnValueOnce([]);
  await choose('open');
  expect(calls('closed_chat_owners')).toEqual([{ sessionIds: [other] }]);
  expect(calls('open_session_anywhere')).toEqual([]);
  expect(second.textContent).toBe(next.id);
});
