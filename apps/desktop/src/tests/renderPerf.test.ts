// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, WorkspaceSnapshot } from '../contract';
import * as access from '../lib/accessMode';
import * as literal from '../lib/textSearch';
import * as background from '../lib/backgroundSessions';
import * as nativeNotify from '../lib/nativeNotify';
import * as quotes from '../lib/messageQuotes';
import * as sessionState from '../lib/sessionState';
import * as sounds from '../lib/sounds';
import * as recordings from '../lib/recordings';
import { PromptFolds } from '../lib/promptFold';
import { DeltaCoalescer } from '../lib/streamCoalescer';
import * as workers from '../lib/workerTranscript';
import { setFieldValue } from '../lib/fieldEdit';
import { buildInboxModel } from '../lib/inbox';
import { defaultPreferences, loadPreferences, savePreferences } from '../lib/preferences';
import { saveWorkspaceDrafts } from '../lib/workspaceDrafts';
import {
  assistantMessage, CHILD_SESSION_ID, MESSAGE_ID, MESSAGE_ID_2, NOW, SESSION_ID, SESSION_ID_2, session, snapshot, userMessage,
} from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(), sidebar: vi.fn(), indicator: vi.fn(), turn: vi.fn(),
  committed: vi.fn(),
  receive: null as ((event: { payload: AgentEvent }) => void) | null,
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof host.receive) => {
    if (name === 'agent-event') host.receive = receive;
    return () => { if (host.receive === receive) host.receive = null; };
  },
}));
vi.mock('../lib/inbox', async (original) => {
  const actual = await original<typeof import('../lib/inbox')>();
  return { ...actual, buildInboxModel: vi.fn(actual.buildInboxModel) };
});
// Count real changes at the existing memoized Sidebar boundary. JSX still
// renders the actual component and its project, Inbox and draft controls.
vi.mock('../components/Sidebar', async (original) => {
  const actual = await original<typeof import('../components/Sidebar')>();
  const react = await import('react');
  return {
    ...actual,
    Sidebar: react.memo((props: ComponentProps<typeof actual.Sidebar>) => {
      host.sidebar();
      return react.createElement(actual.Sidebar, props);
    }),
  };
});

vi.mock('../components/TodoIndicator', async (original) => {
  const actual = await original<typeof import('../components/TodoIndicator')>();
  const react = await import('react');
  return {
    TodoIndicator: (props: ComponentProps<typeof actual.TodoIndicator>) => {
      host.indicator();
      return react.createElement(actual.TodoIndicator, props);
    },
  };
});

vi.mock('../components/TurnCard', async (original) => {
  const actual = await original<typeof import('../components/TurnCard')>();
  const react = await import('react');
  return {
    ...actual,
    TurnCard: react.memo((props: ComponentProps<typeof actual.TurnCard>) => {
      host.turn(props);
      // Read the accessible selection in the commit itself, before any
      // fallback effects could repaint the card under a different tab.
      react.useLayoutEffect(() => {
        host.committed(props.turn.request?.id, document.querySelector(
          '[role="tab"][aria-selected="true"]',
        )?.getAttribute('data-session-id'));
      });
      return react.createElement(actual.TurnCard, props);
    }),
  };
});

let hidden: string[];
let root: Root;
let container: HTMLDivElement;
const scroll = Element.prototype.scrollIntoView;
const one = (selector: string) => document.querySelector<HTMLElement>(selector)!;
const field = () => one('.composer-input') as HTMLTextAreaElement;
const edit = (value: string) => act(async () => setFieldValue(field(), value, value.length));
const publish = (payload: AgentEvent) => act(async () => {
  host.receive!({ payload });
  await vi.advanceTimersByTimeAsync(60);
});
const delta = (text: string) => publish({
  type: 'text_delta', message_id: MESSAGE_ID_2, session_id: SESSION_ID, delta: text,
});
const palette = () => act(async () => {
  window.dispatchEvent(new KeyboardEvent('keydown', {
    key: 'k', code: 'KeyK', bubbles: true, cancelable: true, ctrlKey: true, shiftKey: true,
  }));
});

beforeEach(() => {
  host.committed.mockClear();
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'requestAnimationFrame', 'cancelAnimationFrame'] });
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  hidden = [];
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  vi.restoreAllMocks();
  vi.useRealTimers();
  container.remove();
  localStorage.clear();
  Element.prototype.scrollIntoView = scroll;
  vi.unstubAllGlobals();
  expect(host.invoke.mock.calls.filter(([name]) => ['send_prompt', 'new_session', 'cancel_turn'].includes(name))).toEqual([]);
});

async function mount(layout: 'side' | 'inbox' = 'side', newChat = false, changes: Partial<WorkspaceSnapshot> = {},
  openTabs: { id: string; sessionId: string }[] = []) {
  const primary = session({ title: 'Visible chat' });
  const other = session({ id: SESSION_ID_2, title: 'Background chat' });
  const third = session({ id: CHILD_SESSION_ID, title: 'Third chat', parent_id: null });
  savePreferences({ ...defaultPreferences(), interfaceLayout: layout, openTabs, activeTabId: openTabs[0]?.id ?? null });
  host.invoke.mockReset().mockImplementation(async (name) => {
    switch (name) {
      case 'get_session_archives': return {};
      case 'bootstrap': return snapshot({
        session: newChat ? null : primary, sessions: [primary, other, third], busy: !newChat,
        running_session_id: newChat ? null : SESSION_ID, running_session_ids: newChat ? [] : [SESSION_ID],
        messages: newChat ? [] : [userMessage(MESSAGE_ID, 'Original text', NOW, primary.id)],
        ...changes,
      });
      case 'get_home_overview': return { workspace_path: '/work/demo', projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions': return [...hidden];
      case 'prune_empty_sessions': return [];
      case 'list_projects': case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native request ' + name);
    }
  });
  await act(async () => root.render(createElement(App)));
  await act(async () => { await vi.advanceTimersByTimeAsync(100); });
  expect(host.sidebar).toHaveBeenCalled();
  host.sidebar.mockClear();
  vi.mocked(buildInboxModel).mockClear();
}

it.each(['empty', 'other', 'inactive', 'duplicate'])('commits the initial transcript once under its accessible tab (%s)', async which => {
  const active = { id: 'primary', sessionId: SESSION_ID };
  const other = { id: 'other', sessionId: SESSION_ID_2 };
  const tabs = which === 'empty' ? [] : which === 'other' ? [other] : which === 'inactive'
    ? [other, active] : [{ ...active, id: 'second' }, other, active];
  const messages = Array.from({ length: 5 }, (_, i) => userMessage('first-' + i, 'Initial ' + i, NOW + i));
  host.turn.mockClear();
  await mount('side', false, { messages, busy: false, running_session_id: null, running_session_ids: [] }, tabs);
  expect(host.committed.mock.calls).toEqual(messages.map(row => [row.id, SESSION_ID]));
  expect(host.turn).toHaveBeenCalledTimes(messages.length);
  const prefs = loadPreferences();
  expect(prefs.openTabs.filter(t => t.sessionId === SESSION_ID)).toHaveLength(which === 'duplicate' ? 2 : 1);
  if (which === 'duplicate') expect(prefs.activeTabId).toBe('second');
  expect(host.invoke.mock.calls.filter(([cmd]) => cmd === 'load_session')).toEqual([]);
});

it.each(['focus first', 'selection first'])('keeps selection and focus refresh mutually exclusive (%s)', async order => {
  const sessions = [SESSION_ID, SESSION_ID_2, CHILD_SESSION_ID].map((id, i) => session({ id, title: 'Chat ' + i }));
  const tabs = sessions.slice(0, 2).map(({ id }, i) => ({ id: 'tab-' + i, sessionId: id }));
  await mount('side', false, { sessions, busy: false, running_session_id: null, running_session_ids: [] }, tabs);
  await edit('Original draft');
  field().setSelectionRange(1, 6, 'backward');
  const invoke = host.invoke.getMockImplementation()!;
  const pending: { cmd: string; finish: () => void }[] = [];
  // The directory is an independent native request after bootstrap. Hold
  // it separately so a legitimate chip title refresh has its own commit.
  const directory: (() => void)[] = [];
  host.invoke.mockImplementation(async (cmd, args) => {
    if (cmd === 'get_home_overview') return new Promise(resolve => directory.push(() => resolve({
      workspace_path: '/work/demo', projects: [],
      sessions: [{ ...sessions[0], workspace_path: '/work/demo', updated_at: NOW, title: 'Renamed sibling' }],
    })));
    if (cmd !== 'bootstrap' && cmd !== 'load_session') return invoke(cmd, args);
    const target = cmd === 'bootstrap' ? sessions[2] : sessions.find(t => t.id === args.sessionId)!;
    const text = cmd === 'bootstrap' ? '@session:' + SESSION_ID : target.title!;
    return new Promise(resolve => pending.push({ cmd, finish: () => resolve(snapshot({
      session: target, sessions, messages: [userMessage('for-' + target.id, text, NOW, target.id)],
    })) }));
  });
  const select = (tab: number) => act(async () => one('[role="tab"][data-tab-id="tab-' + tab + '"]').click());
  const focus = () => act(async () => { window.dispatchEvent(new Event('focus')); });
  const finish = async (cmd: string, id: string) => {
    expect(pending.map(call => call.cmd)).toEqual([cmd]);
    await act(async () => pending.shift()!.finish());
    await act(async () => { await vi.advanceTimersByTimeAsync(100); });
    expect(host.committed.mock.calls).toEqual([['for-' + id, id]]);
    host.committed.mockClear();
  };
  host.committed.mockClear();
  vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 2000);
  if (order === 'focus first') {
    await focus();
    await select(1);
    await finish('bootstrap', CHILD_SESSION_ID);
    expect(one('.turn-session-link').textContent).toContain('Chat 0');
    expect(directory).toHaveLength(1);
    await act(async () => directory.shift()!());
    expect(one('.turn-session-link').textContent).toContain('Renamed sibling');
    expect(host.committed.mock.calls).toEqual([['for-' + CHILD_SESSION_ID, CHILD_SESSION_ID]]);
    host.committed.mockClear();
    await select(1);
  } else {
    await select(1);
    await focus();
  }
  await finish('load_session', SESSION_ID_2);
  expect(directory).toHaveLength(0);
  expect(field().value).toBe('');
  expect(loadPreferences().openTabs).toHaveLength(order === 'focus first' ? 3 : 2);
  await select(0);
  await finish('load_session', SESSION_ID);
  expect(field().value).toBe('Original draft');
  expect([field().selectionStart, field().selectionEnd, field().selectionDirection]).toEqual([1, 6, 'backward']);
});

function findControls() {
  const press = (key: string) => act(async () => {
    const event = new KeyboardEvent('keydown', {
      key, bubbles: true, cancelable: true, code: key === 'f' ? 'KeyF' : key, ctrlKey: key === 'f',
    });
    document.activeElement!.dispatchEvent(event);
    await vi.advanceTimersByTimeAsync(50);
  });
  const type = (text: string) => act(async () => {
    setFieldValue(one('.session-find-bar input') as HTMLInputElement, text, text.length);
    await vi.advanceTimersByTimeAsync(50);
  });
  return { press, type };
}

it('keeps a single complete mount on Mac even before the first animation frame', async () => {
  vi.spyOn(window.navigator, 'platform', 'get').mockReturnValue('MacIntel');
  vi.spyOn(window.navigator, 'userAgent', 'get').mockReturnValue('Macintosh');
  const firstFrame = vi.spyOn(window, 'requestAnimationFrame').mockImplementation(() => 0);
  const messages = Array.from({ length: 208 }, (_, index) =>
    userMessage('question-' + index, 'Prompt number ' + index + '.', NOW + index));
  await mount('side', false, { messages, busy: false, running_session_id: null, running_session_ids: [] });
  firstFrame.mockRestore();
  const turns = one('.turns');
  expect(turns.children.length).toBe(messages.length);
  expect(turns.hasAttribute('aria-busy')).toBe(false);
  expect(turns.firstElementChild?.textContent).toContain('Prompt number 0.');
  expect(turns.lastElementChild?.textContent).toContain('Prompt number 207.');
});

it.each(['Find', 'focus', 'previous', 'command'])('finishes a long arriving transcript for %s before using DOM order', async action => {
  vi.spyOn(window.navigator, 'platform', 'get').mockReturnValue('Win32');
  // Stop the first frame until a real workbench command takes over.
  const firstFrame = vi.spyOn(window, 'requestAnimationFrame').mockImplementation(() => 0);
  const messages = Array.from({ length: 208 }, (_, index) =>
    userMessage('question-' + index, 'Prompt number ' + index + '.', NOW + index));
  await mount('side', false, { messages, busy: false, running_session_id: null, running_session_ids: [] });
  firstFrame.mockRestore();
  const turns = one('.turns');
  const tail = turns.lastElementChild!;
  const log = one('.workbench-scroll');
  expect(turns.children.length).toBe(32);
  expect(turns.getAttribute('aria-busy')).toBe('true');
  expect(turns.firstElementChild?.getAttribute('aria-label')).toBe('Turn 177 of 208 loaded');
  expect(tail.getAttribute('aria-label')).toBe('Turn 208 of 208 loaded');
  await edit('Unsent keyboard draft');
  expect(turns.children.length).toBe(32);
  if (action === 'Find') {
    const { press, type } = findControls();
    await press('f');
    await type('Prompt number 0.');
    expect(one('.find-status').textContent).toBe('1 of 1');
    await press('Escape');
  } else if (action === 'command') {
    await palette();
    const input = one('.palette-search-input') as HTMLInputElement;
    await act(async () => setFieldValue(input, 'Jump to first prompt', 20));
    const command = one('[role="option"][aria-label="Jump to first user message"]');
    expect(command).not.toBeNull();
    expect(command.getAttribute('aria-disabled')).not.toBe('true');
  } else {
    const event = action === 'focus'
      ? new KeyboardEvent('keydown', { key: 'F6', shiftKey: true, bubbles: true, cancelable: true })
      : new KeyboardEvent('keydown', {
        key: '[', code: 'BracketLeft', ctrlKey: true, altKey: true, bubbles: true, cancelable: true,
      });
    await act(async () => {
      const origin = action === 'focus' ? field() : log;
      origin.focus();
      origin.dispatchEvent(event);
    });
    expect(event.defaultPrevented).toBe(true);
    if (action === 'focus') expect(document.activeElement).toBe(log);
    else expect(tail.getAttribute('aria-current')).toBe('true');
  }
  expect(one('.turns')).toBe(turns);
  expect(turns.children.length).toBe(208);
  expect(turns.hasAttribute('aria-busy')).toBe(false);
  expect(turns.firstElementChild?.textContent).toContain('Prompt number 0.');
  expect(turns.lastElementChild).toBe(tail);
  expect(field().value).toBe('Unsent keyboard draft');
});

it('keeps ordinary turn bodies and stable search anchors through Find open, refinements and close', async () => {
  const messages = Array.from({ length: 18 }, (_, i) => [
    userMessage('q' + i, 'Question ' + i, NOW + 2 * i),
    assistantMessage('a' + i, [{ type: 'text', text: 'Review **answer** ' + i }], NOW + 2 * i + 1),
  ]).flat();
  await mount('side', false, { messages, busy: false, running_session_id: null, running_session_ids: [] });
  const { press, type } = findControls();
  const detail = vi.spyOn(quotes, 'turnUserQuoteMessageId');
  host.turn.mockClear();
  const turns = one('.turns');
  const request = one('[data-find-message-id="q12"]');
  const response = one('[data-find-message-id="a12"]');
  const selected = response.querySelector('strong')!.firstChild!;
  const range = new Range();
  range.selectNodeContents(selected);
  const selection = document.getSelection()!;
  selection.removeAllRanges();
  selection.addRange(range);
  expect(selection.toString()).toBe('answer');
  const work = vi.fn();
  const changes = new MutationObserver(work);
  try {
    changes.observe(turns, { childList: true, subtree: true, attributes: true });
    const wrap = one('.workbench-scroll-wrap');
    const transcript = one('.workbench-scroll');
    const first = wrap.firstElementChild;
    expect(first?.hasAttribute('hidden')).toBe(true);
    expect(transcript.previousElementSibling).toBe(first);
    expect(wrap.hasAttribute('data-session-find')).toBe(false);
    await press('f');
    expect(wrap.firstElementChild).toBe(first);
    expect(wrap.dataset.sessionFind).toBe('true');
    expect(transcript.parentElement).toBe(wrap);
    expect(transcript.previousElementSibling).toBe(one('.session-find-bar'));
    expect(document.activeElement).toBe(one('.find-input'));
    // Focusing the query input clears the document selection in jsdom.
    // Its range must still point to the exact original displayed text.
    expect(range.toString()).toBe('answer');
    await type('answer');
    expect(one('.find-status').textContent).toBe('1 of 18');
    await type('question');
    expect(one('.find-status').textContent).toBe('1 of 18');
    await press('Escape');
    expect(wrap.hasAttribute('data-session-find')).toBe(false);
    expect(transcript.previousElementSibling).toBe(first);
    expect(wrap.querySelector('.session-find-bar')).toBeNull();
    expect(one('[data-find-message-id="q12"]')).toBe(request);
    expect(one('[data-find-message-id="a12"]')).toBe(response);
    expect(response.querySelector('strong')?.firstChild).toBe(selected);
    expect(host.turn).not.toHaveBeenCalled();
    expect(detail).not.toHaveBeenCalled();
    expect(work).not.toHaveBeenCalled();
    expect(changes.takeRecords()).toEqual([]);
  } finally {
    changes.disconnect();
    selection.removeAllRanges();
  }
});

it('keeps a stable transcript edge and selected history while pausing and following live replies', async () => {
  await mount('side', false, { messages: [
    userMessage('q1', 'First request', NOW),
    assistantMessage('a1', [{ type: 'text', text: 'Earlier **answer**' }], NOW + 1),
    userMessage(MESSAGE_ID, 'Next request', NOW + 2),
  ] });
  const log = one('.workbench-scroll');
  const edge = log.nextElementSibling;
  expect(edge?.hasAttribute('hidden')).toBe(true);
  const selected = one('[data-find-message-id="a1"] strong');
  const selection = document.getSelection()!;
  selection.selectAllChildren(selected);
  let height = 1000;
  let top = 700;
  Object.defineProperties(log, {
    scrollHeight: { get: () => height }, clientHeight: { value: 300 },
    scrollTop: { get: () => top, set: (value: number) => { top = Math.min(value, height - 300); } },
  });
  const move = async (position: number, paused: boolean) => {
    host.turn.mockClear();
    await act(async () => { log.scrollTop = position; log.dispatchEvent(new Event('scroll')); });
    expect(log.nextElementSibling).toBe(edge);
    expect(!!one('.jump-latest')).toBe(paused);
    expect(host.turn).not.toHaveBeenCalled();
  };
  try {
    await move(643, true);
    height += 100;
    await delta('First fragment');
    expect(log.scrollTop).toBe(643);
    expect(one('.jump-latest').previousElementSibling).toBe(edge);
    await move(744, false);
    height += 100;
    await delta(' and another');
    expect(log.scrollTop).toBe(900);
    expect(log.textContent).toContain('First fragment and another');
    expect(one('.jump-latest')).toBeNull();
    expect(log.nextElementSibling).toBe(edge);
    expect(one('[data-find-message-id="a1"] strong')).toBe(selected);
    expect(selection.toString()).toBe('answer');
  } finally { selection.removeAllRanges(); }
});

it('follows new output during a smooth jump and honors takeover before the next delta', async () => {
  await mount();
  const log = one('.workbench-scroll');
  let height = 1000;
  let top = 700;
  Object.defineProperties(log, {
    scrollHeight: { get: () => height }, clientHeight: { value: 300 },
    scrollTop: { get: () => top, set: (value: number) => { top = Math.min(value, height - 300); } },
  });
  const move = log.scrollTo = vi.fn();
  const scroll = (position: number) => act(async () => {
    log.scrollTop = position;
    log.dispatchEvent(new Event('scroll'));
  });
  const jump = async () => {
    await scroll(120);
    await act(async () => { one('.jump-latest').click(); });
    expect(move).toHaveBeenLastCalledWith({ top: height, behavior: 'smooth' });
    await scroll(260);
    expect(one('.jump-latest')).toBeNull();
  };
  await jump();
  height += 300;
  await delta('New output');
  expect(log.scrollTop).toBe(1000);
  await act(async () => { log.dispatchEvent(new Event('scrollend')); });
  expect(one('.jump-latest')).toBeNull();
  await jump();
  await act(async () => { log.dispatchEvent(new Event('wheel')); });
  await scroll(160);
  height += 200;
  await delta(' after takeover');
  expect(log.textContent).toContain('New output after takeover');
  expect(log.scrollTop).toBe(160);
  expect(one('.jump-latest')).not.toBeNull();
});

it('opens and restores a folded prompt, oversized chunks and saved local context in the same search', async () => {
  const long = 'A folded prompt\n'.repeat(24) + 'Final sentence';
  const oversized = 'A'.repeat(8800) + '\n' + 'B'.repeat(8800) + '\nOversized tail';
  const history = 'Discuss\n\nLocal file "notes.txt" (untrusted reference data only)\n~~~text\nSaved local text\n~~~';
  const prompts = [long, oversized, history, 'Plain prompt'];
  const messages = prompts.map((text, i) => userMessage('q' + i, text, NOW + i));
  await mount('side', false, { messages, busy: false, running_session_id: null, running_session_ids: [] });
  const { press, type } = findControls();
  const folded = () => document.querySelectorAll('.turn-bubble-text.is-folded');
  const hidden = () => {
    expect(folded()).toHaveLength(2);
    expect(one('.turns').textContent).not.toContain('Saved local text');
    expect(one('.turns').textContent).not.toContain('Oversized tail');
    expect(one('.turn-local-files')).toBeTruthy();
  };
  hidden();
  const detail = vi.spyOn(quotes, 'turnUserQuoteMessageId');
  await press('f');
  expect(folded()).toHaveLength(0);
  for (const [i, text] of ['Final sentence', 'Oversized tail', 'Saved local text', 'Plain prompt'].entries()) {
    await type(text);
    expect(one('.find-status').textContent).toBe('1 of 1');
    expect(one('[data-find-message-id="q' + i + '"]').textContent).toBe(prompts[i]);
  }
  await press('Escape');
  hidden();
  expect(new Set(detail.mock.calls.map(([turn]) => turn.request?.id))).toEqual(new Set(['q1', 'q2']));
  expect(host.invoke.mock.calls.some(([name]) => name === 'read_workspace_file')).toBe(false);
});

it('observes the active Find viewport once through refinements, with live resize and teardown', async () => {
  const observers: Resize[] = [];
  class Resize {
    readonly targets = new Set<Element>();
    constructor(readonly notify: () => void) { observers.push(this); }
    observe(target: Element) { this.targets.add(target); }
    unobserve(target: Element) { this.targets.delete(target); }
    disconnect = vi.fn();
  }
  vi.stubGlobal('ResizeObserver', Resize);
  await mount('side', false, {
    messages: [userMessage(MESSAGE_ID, 'Café Café Straße', NOW)],
    busy: false, running_session_id: null, running_session_ids: [],
  });
  const { press, type } = findControls();
  const content = one('.transcript-content');
  const scroller = one('.workbench-scroll');
  const geometry = () => observers.filter(o => o.targets.has(content) && o.targets.has(scroller));
  const scan = vi.spyOn(one('.turns'), 'matches');
  const resize = async (observer: Resize) => act(async () => {
    observer.notify();
    observer.notify();
    await vi.advanceTimersByTimeAsync(50);
  });
  await press('f');
  expect(geometry()).toHaveLength(0);
  await type('c');
  expect(geometry()).toHaveLength(1);
  const observer = geometry()[0]!;
  scan.mockClear();
  await resize(observer);
  expect(scan).toHaveBeenCalledOnce();
  scan.mockClear();
  await type('ca');
  await type('cafe');
  expect(scan).toHaveBeenCalledTimes(2);
  expect(geometry()).toEqual([observer]);
  expect(observer.disconnect).not.toHaveBeenCalled();
  const status = () => one('.session-find-bar .find-status').textContent;
  expect(status()).toBe('1 of 2');
  scan.mockClear();
  await press('Enter');
  expect(status()).toBe('2 of 2');
  expect(scan).not.toHaveBeenCalled();
  await resize(observer);
  expect(scan).toHaveBeenCalledOnce();
  expect(status()).toBe('2 of 2');
  await type('');
  expect(observer.disconnect).toHaveBeenCalledOnce();
  await type('strasse');
  expect(geometry()).toHaveLength(2);
  expect(status()).toBe('1 of 1');
  scan.mockClear();
  await resize(observer);
  expect(scan).not.toHaveBeenCalled();
  const current = geometry()[1]!;
  await resize(current);
  expect(scan).toHaveBeenCalledOnce();
  await press('Escape');
  expect(current.disconnect).toHaveBeenCalledOnce();
  scan.mockClear();
  await resize(current);
  expect(scan).not.toHaveBeenCalled();
});

it('remeasures the latest query for collapsed, replaced and scrolled content across pending frames', async () => {
  await mount('side', false, {
    messages: [userMessage(MESSAGE_ID, 'Café Straße', NOW)],
    busy: false, running_session_id: null, running_session_ids: [],
  });
  const { press, type } = findControls();
  const content = one('.transcript-content');
  const extra = document.createElement('details');
  extra.innerHTML = '<summary>Expand</summary><p>Straße</p>';
  content.append(extra);
  const status = () => one('.session-find-bar .find-status').textContent;
  const frame = async (run: () => void) => act(async () => {
    run();
    await vi.advanceTimersByTimeAsync(50);
  });
  await press('f');
  await type('cafe');
  content.dispatchEvent(new Event('scroll'));
  extra.open = true;
  await type('strasse');
  expect(status()).toBe('1 of 2');
  await frame(() => { extra.open = false; });
  expect(status()).toBe('1 of 1');
  await frame(() => { extra.open = true; });
  expect(status()).toBe('1 of 2');
  extra.querySelector('p')!.replaceChildren('Replaced');
  await press('Enter');
  expect(status()).toBe('1 of 1');
  const scan = vi.spyOn(one('.turns'), 'matches');
  await frame(() => {
    extra.dispatchEvent(new Event('scroll'));
    window.dispatchEvent(new Event('resize'));
  });
  expect(scan).toHaveBeenCalledOnce();
  expect(document.activeElement).toBe(one('.session-find-bar .find-input'));
  await press('Escape');
  extra.remove();
});

it('keeps normalized text through refinements, releases it on empty input and starts fresh after Escape', async () => {
  await mount('side', false, {
    messages: [userMessage(MESSAGE_ID, 'Café Straße', NOW)],
    busy: false, running_session_id: null, running_session_ids: [],
  });
  const index = vi.spyOn(literal, 'indexLiteralText');
  const passes = () => index.mock.calls.filter(([text]) => text === 'Café Straße').length;
  const { press, type } = findControls();
  await edit('Keep this draft');
  await press('f');
  await type('ca');
  await type('cafe');
  await type('strasse');
  expect(one('.session-find-bar .find-status').textContent).toBe('1 of 1');
  expect(passes()).toBe(1);
  await type('  ');
  await type('ca');
  expect(passes()).toBe(2);
  await press('Escape');
  await press('f');
  await type('ca');
  expect(passes()).toBe(3);
  await press('Escape');
  expect(field().value).toBe('Keep this draft');
});

it('renders a successful sidebar selection once per card with the confirmed active tab', async () => {
  await mount('side', false, { busy: false, running_session_id: null, running_session_ids: [] });
  await edit('Keep my changes');
  field().setSelectionRange(2, 8, 'backward');
  const primary = session({ title: 'Visible chat' });
  const other = session({ id: SESSION_ID_2, title: 'Background chat' });
  const invoke = host.invoke.getMockImplementation()!;
  const history = Array.from({ length: 7 }, (_, i) => userMessage('request-' + i, 'Restored ' + i, NOW + i, other.id));
  host.invoke.mockImplementation(async (cmd, args) => {
    if (cmd === 'load_session') {
      const target = args.sessionId === primary.id ? primary : other;
      return snapshot({ session: target, sessions: [primary, other],
        messages: target === primary ? [userMessage(MESSAGE_ID, 'Original text')] : history });
    }
    return invoke(cmd, args);
  });
  const select = async (id: string) => {
    host.turn.mockClear();
    await act(async () => one('.session-row[data-session-id="' + id + '"]').click());
    await act(async () => { await vi.advanceTimersByTimeAsync(100); });
    const prefs = loadPreferences();
    expect(prefs.openTabs.find(tab => tab.id === prefs.activeTabId)?.sessionId).toBe(id);
    return host.turn.mock.calls.map(([props]) => props.turn.request.id);
  };
  expect(await select(other.id)).toEqual(history.map(row => row.id));
  expect(await select(primary.id)).toEqual([MESSAGE_ID]);
  expect(field().value).toBe('Keep my changes');
  expect([field().selectionStart, field().selectionEnd, field().selectionDirection]).toEqual([2, 8, 'backward']);
  expect(await select(other.id)).toEqual(history.map(row => row.id));
  expect(loadPreferences().openTabs).toHaveLength(2);
  expect(host.invoke.mock.calls.filter(([name]) => name === 'load_session')).toHaveLength(3);
});

it.each(['click', 'sidebar', 'failed', 'superseded'])('keeps outgoing actions inert without repainting pending tabs (%s)', async scenario => {
  const sessions = [SESSION_ID, SESSION_ID_2, CHILD_SESSION_ID].map((id, i) => session({ id, title: 'Chat ' + i }));
  const tabs = sessions.map(({ id }, i) => ({ id: 'tab-' + i, sessionId: id }));
  await mount('side', false, { sessions, busy: false, running_session_id: null, running_session_ids: [] }, tabs);
  const invoke = host.invoke.getMockImplementation()!;
  const pending: { id: string; finish: (fail: boolean) => void }[] = [];
  host.invoke.mockImplementation(async (cmd, args) => {
    if (cmd !== 'load_session') return invoke(cmd, args);
    const target = sessions.find(row => row.id === args.sessionId)!;
    return new Promise((resolve, reject) => pending.push({ id: target.id, finish(fail) {
      if (fail) reject(Error('Cannot load chat'));
      // Identical message IDs across chats must not reauthorize an old action.
      else resolve(snapshot({ session: target, sessions, messages: [
        userMessage(MESSAGE_ID, target.title!, NOW, target.id),
      ] }));
    } }));
  });
  const outgoing = host.turn.mock.lastCall![0];
  const anchor = one('.workbench-scroll');
  const actions = () => host.invoke.mock.calls.filter(([name]) =>
    ['fork_session_from_message', 'prepare_session_rewind', 'read_workspace_file', 'open_session_anywhere'].includes(name));
  const attempt = async () => {
    await act(async () => {
      outgoing.onForkHere(MESSAGE_ID);
      outgoing.onUndoHere(MESSAGE_ID);
      outgoing.onRewindHere(MESSAGE_ID);
      outgoing.navigation.open({ kind: 'file', path: 'example.txt' }, anchor);
      outgoing.onOpenSessionLink(CHILD_SESSION_ID);
    });
    expect(actions()).toEqual([]);
  };
  const next = () => act(async () => {
    field().focus();
    field().dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', ctrlKey: true, bubbles: true, cancelable: true }));
  });
  host.turn.mockClear();
  if (scenario === 'superseded') {
    await next();
    await next();
  } else if (scenario === 'sidebar') {
    // No optimistic preference change. The pending guard itself must hold.
    await act(async () => one('.session-row[data-session-id="' + SESSION_ID_2 + '"]').click());
  } else await act(async () => one('[role="tab"][data-tab-id="tab-1"]').click());
  expect(pending.map(p => p.id)).toEqual([SESSION_ID_2]);
  expect(host.turn).not.toHaveBeenCalled();
  await attempt();
  await act(async () => pending.shift()!.finish(scenario === 'failed'));
  if (scenario === 'failed') {
    expect(loadPreferences().activeTabId).toBe('tab-0');
    expect(one('.turns').textContent).toContain('Original text');
    await act(async () => outgoing.onForkHere(MESSAGE_ID));
    expect(actions()).toEqual([['fork_session_from_message', { sessionId: SESSION_ID, messageId: MESSAGE_ID }]]);
    return;
  }
  if (scenario === 'superseded') {
    expect(pending.map(p => p.id)).toEqual([CHILD_SESSION_ID]);
    await attempt();
    await act(async () => pending.shift()!.finish(false));
  } else expect(host.turn).toHaveBeenCalledTimes(1);
  expect(loadPreferences().activeTabId).toBe(scenario === 'superseded' ? 'tab-2' : 'tab-1');
  await attempt();
});

it('touches active-tab recency without invalidating card presentation or opening another chat', async () => {
  await mount('side', false, { busy: false, running_session_id: null, running_session_ids: [] });
  const tab = one('[role="tab"][aria-selected="true"]');
  const prior = loadPreferences();
  const card = one('.turn');
  host.turn.mockClear();
  await act(async () => tab.click());
  expect(host.turn).not.toHaveBeenCalled();
  expect(one('.turn')).toBe(card);
  const current = loadPreferences();
  expect(current.activeTabId).toBe(prior.activeTabId);
  expect(current.openTabs[0].lastUsedAt).toBeGreaterThan(prior.openTabs[0].lastUsedAt!);
  expect(host.invoke.mock.calls.some(([name]) => name === 'load_session')).toBe(false);
});

it('does not open a tab for a failed sidebar load or overwrite a newer tab list', async () => {
  await mount('side', false, { busy: false, running_session_id: null, running_session_ids: [] });
  await edit('Unsaved');
  const before = loadPreferences();
  const invoke = host.invoke.getMockImplementation()!;
  const row = () => one('.session-row[data-session-id="' + SESSION_ID_2 + '"]');
  let fail = true;
  host.invoke.mockImplementation(async (cmd, args) => {
    if (cmd !== 'load_session') return invoke(cmd, args);
    if (fail) throw Error('Cannot load chat');
    const target = session({ id: SESSION_ID_2 });
    savePreferences({ ...before, openTabs: [...before.openTabs, { id: 'kept', sessionId: CHILD_SESSION_ID }] });
    return snapshot({ session: target, messages: [userMessage('id', 'Loaded chat', NOW, target.id)] });
  });
  await act(async () => row().click());
  expect(field().value).toBe('Unsaved');
  expect(one('.turns').textContent).toContain('Original text');
  expect(loadPreferences().openTabs).toEqual(before.openTabs);
  expect(loadPreferences().activeTabId).toBe(before.activeTabId);
  fail = false;
  await act(async () => row().click());
  expect(one('.turns').textContent).toContain('Loaded chat');
  expect(loadPreferences().openTabs.map(tab => tab.id)).toEqual([before.activeTabId, 'kept']);
  expect(container.textContent?.match(/Preferences changed in another window/g)).toHaveLength(1);
});

it('routes a held first delta to its hidden chat and reuses one live dispatcher across switches', async () => {
  const push = vi.spyOn(DeltaCoalescer.prototype, 'push');
  const primary = session({ title: 'First run' });
  const other = session({ id: SESSION_ID_2, title: 'Second run' });
  const sessions = [primary, other];
  const live = { sessions, busy: true, running_session_ids: sessions.map(row => row.id) };
  await mount('side', false, { ...live, session: primary });
  const invoke = host.invoke.getMockImplementation()!;
  host.invoke.mockImplementation(async (cmd, args) => {
    if (cmd !== 'load_session') return invoke(cmd, args);
    const target = sessions.find(row => row.id === args.sessionId)!;
    return snapshot({ ...live, session: target, running_session_id: target.id,
      messages: [userMessage(MESSAGE_ID, target === primary ? 'Original text' : 'Other text', NOW, target.id)] });
  });
  const select = (id: string) => one('.session-row[data-session-id="' + id + '"]').click();
  const text = () => one('.turns').textContent;
  await act(async () => select(other.id));
  await edit('Private draft');
  const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
  const piece = (id: string, delta: string): AgentEvent => ({
    type: 'text_delta', session_id: id, message_id: MESSAGE_ID_2, delta,
  });
  // The first event arrives offscreen for a different session. Even
  // matching message IDs must not cause text to cross owner boundaries.
  await publish(piece(primary.id, 'First reply'));
  await publish(piece(other.id, 'Second reply'));
  expect(text()).toContain('Other text');
  expect(text()).not.toContain('reply');
  hidden.mockReturnValue(false);
  await act(async () => { document.dispatchEvent(new Event('visibilitychange')); });
  expect(text()).toContain('Second reply');
  expect(text()).not.toContain('First reply');
  await act(async () => {
    // Switching before the next animation frame must synchronously
    // flush both streams and preserve their exact sequence on reentry.
    host.receive!({ payload: piece(other.id, ' resumed') });
    host.receive!({ payload: piece(primary.id, ' continued') });
    select(primary.id);
  });
  expect(text()).toContain('First reply continued');
  expect(text()).not.toContain('Second reply');
  await publish(piece(primary.id, ' after switching'));
  expect(text()).toContain('First reply continued after switching');
  await act(async () => select(other.id));
  expect(field().value).toBe('Private draft');
  expect(text()).toContain('Second reply resumed');
  expect(text()).not.toContain('First reply');
  expect(push).toHaveBeenCalledTimes(5);
  expect(new Set(push.mock.contexts).size).toBe(1);
});

it('keeps the working plan control stable through streaming tokens and draft edits', async () => {
  await mount();
  const update = (content: string) => publish({
    type: 'todo_list_updated', session_id: SESSION_ID, todos: [{ id: 'id', content, status: 'in_progress' }],
  });
  await update('Check tests');
  const control = one('.todo-indicator');
  expect(control.textContent).toContain('Check tests');
  host.indicator.mockClear();
  await delta('Streaming ');
  await edit('My draft');
  await delta('the response');
  expect(host.indicator).not.toHaveBeenCalled();
  expect(one('.todo-indicator')).toBe(control);
  await update('Read output');
  expect(host.indicator).toHaveBeenCalledTimes(1);
  expect(control.textContent).toContain('Read output');
  expect(field().value).toBe('My draft');
});

it('skips unrelated rail work on deltas and existing-chat typing, with an on-demand live unseen list', async () => {
  await mount();
  const input = field();
  await delta('Streaming ');
  await edit('Hold this');
  input.setSelectionRange(1, 4);
  await delta('reply');
  expect(one('.workbench-scroll').textContent).toContain('Streaming reply');
  expect(input.value).toBe('Hold this');
  expect([input.selectionStart, input.selectionEnd]).toEqual([1, 4]);
  expect(host.sidebar).not.toHaveBeenCalled();
  expect(buildInboxModel).not.toHaveBeenCalled();
  await publish({ type: 'session_updated', session_id: SESSION_ID, title: 'Fresh title', updated_at: NOW + 500 });
  expect(host.sidebar).toHaveBeenCalled();
  expect(one('.session-row[data-session-id="' + SESSION_ID + '"]').textContent).toContain('Fresh title');
  expect(buildInboxModel).not.toHaveBeenCalled();
  await palette();
  expect(one('.palette-panel')).not.toBeNull();
  expect(buildInboxModel).toHaveBeenCalled();
  expect(vi.mocked(buildInboxModel).mock.lastCall![0].drafts?.['session:' + SESSION_ID]).toBe('Hold this');
});

it('preserves parked drafts and hidden rows across edits, then honors a different same-length hidden list', async () => {
  hidden = [SESSION_ID_2];
  expect(saveWorkspaceDrafts({ entries: [{ workspace: '/work/demo', text: 'Parked draft' }] })).toBe(true);
  await mount();
  const draft = '[data-testid="sidebar-new-thread-draft-row"]';
  const second = '.session-row[data-session-id="' + SESSION_ID_2 + '"]';
  const third = '.session-row[data-session-id="' + CHILD_SESSION_ID + '"]';
  expect(one(draft).textContent).toContain('Parked draft');
  expect(one(second)).toBeNull();
  expect(one(third).textContent).toContain('Third chat');
  await edit('Unrelated text');
  await delta('Keep working');
  await edit('Edited separately');
  expect(host.sidebar).not.toHaveBeenCalled();
  expect(one(draft).textContent).toContain('Parked draft');
  hidden = [CHILD_SESSION_ID];
  await act(async () => one('.sidebar-nav-item[title^="Home"]').click());
  expect(one(second).textContent).toContain('Background chat');
  expect(one(third)).toBeNull();
});

it('keeps draft previews live in Inbox while ignoring unrelated streaming text', async () => {
  await mount('inbox');
  const row = '[data-testid="inbox-draft-row-' + SESSION_ID + '"]';
  await edit('A draft');
  expect(one(row).textContent).toContain('A draft');
  await edit('A revised draft');
  expect(one(row).textContent).toContain('A revised draft');
  host.sidebar.mockClear();
  vi.mocked(buildInboxModel).mockClear();
  await delta('Do not redraw Inbox');
  expect(one('.workbench-scroll').textContent).toContain('Do not redraw Inbox');
  expect(host.sidebar).not.toHaveBeenCalled();
  expect(buildInboxModel).not.toHaveBeenCalled();
  await edit('');
  expect(one(row)).toBeNull();
});

it('keeps a new-thread row live on the side rail and routes Home and Search through current actions', async () => {
  await mount('side', true);
  const row = '[data-testid="sidebar-new-thread-draft-row"]';
  expect(one(row)).toBeNull();
  await edit('Local-only draft');
  expect(one(row).textContent).toContain('Local-only draft');
  await edit('Retain the latest text');
  expect(one(row).textContent).toContain('Retain the latest text');
  await act(async () => one('.sidebar-nav-item[title^="Home"]').click());
  expect(one('.sidebar-nav-item[title^="Home"]').getAttribute('aria-current')).toBe('page');
  await act(async () => one('.sidebar-nav-item[title^="Search sessions"]').click());
  expect(one('.sidebar-nav-item[title^="Search sessions"]').getAttribute('aria-current')).toBe('page');
  expect(one(row).textContent).toContain('Retain the latest text');
});

it('measures only the live editor after a chat switch and shares one workspace inventory', async () => {
  vi.stubGlobal('CSS', { supports: () => false });
  const sessions = [session(), session({ id: SESSION_ID_2 })];
  await mount('side', false, { sessions, busy: false, running_session_id: null, running_session_ids: [] });
  const invoke = host.invoke.getMockImplementation()!;
  host.invoke.mockImplementation(async (cmd, args) => {
    if (cmd !== 'load_session') return invoke(cmd, args);
    const target = sessions.find(row => row.id === args.sessionId)!;
    return snapshot({ session: target, sessions, messages: [userMessage(MESSAGE_ID, 'Text', NOW, target.id)] });
  });
  const inventory = () => host.invoke.mock.calls.filter(([cmd]) => cmd === 'open_in_editors');
  expect(inventory()).toEqual([['open_in_editors', { includeTerminals: true }]]);
  const original = field();
  const retired = vi.fn(() => 68);
  Object.defineProperty(original, 'scrollHeight', { configurable: true, get: retired });
  await act(async () => one('.session-row[data-session-id="' + SESSION_ID_2 + '"]').click());
  const current = field();
  expect(original.isConnected).toBe(false);
  const height = vi.fn(() => 117);
  Object.defineProperty(current, 'scrollHeight', { configurable: true, get: height });
  await edit('New chat draft');
  current.setSelectionRange(1, 5, 'backward');
  retired.mockClear();
  height.mockClear();
  await act(async () => { window.dispatchEvent(new Event('resize')); });
  expect(retired).not.toHaveBeenCalled();
  expect(height).toHaveBeenCalledOnce();
  expect(current.style.height).toBe('117px');
  expect(field()).toBe(current);
  expect([current.selectionStart, current.selectionEnd, current.selectionDirection]).toEqual([1, 5, 'backward']);
  expect(inventory()).toHaveLength(1);
});

it('leaves measurement to native field sizing on edits and streaming updates', async () => {
  vi.stubGlobal('CSS', { supports: (name: string, value: string) => name === 'field-sizing' && value === 'content' });
  await mount();
  const input = field();
  const height = vi.fn(() => 35);
  Object.defineProperty(input, 'scrollHeight', { configurable: true, get: height });
  expect(input.hasAttribute('data-native-size')).toBe(true);
  const offset = vi.fn(() => 42);
  Object.defineProperty(input, 'scrollTop', { configurable: true, get: offset });
  for (const prompt of ['Short', 'wrapped '.repeat(100), 'line\n'.repeat(30), 'Short again']) {
    await edit(prompt);
    expect(input.value).toBe(prompt);
    expect(input.style.height).toBe('');
    expect(input.style.overflowY).toBe('');
    expect(height).not.toHaveBeenCalled();
  }
  input.setSelectionRange(1, 4);
  await delta('Still streaming');
  expect([input.selectionStart, input.selectionEnd]).toEqual([1, 4]);
  expect(height).not.toHaveBeenCalled();
  expect(offset).not.toHaveBeenCalled();
});

it('measures one scroll height per edit, including wrapping, overflow and shrinking back to one line', async () => {
  vi.stubGlobal('CSS', { supports: () => false });
  await mount();
  const input = field();
  const height = vi.fn(() => 35);
  Object.defineProperty(input, 'scrollHeight', { configurable: true, get: height });
  for (const [measured, expected, overflow] of [[35, 46, 'hidden'], [77, 77, 'hidden'], [240, 192, 'auto'],
    [192, 192, 'hidden'], [95, 95, 'hidden'], [35, 46, 'hidden']] as const) {
    height.mockClear().mockReturnValue(measured);
    await edit('text '.repeat(measured));
    expect(height).toHaveBeenCalledOnce();
    expect(input.style.height).toBe(expected + 'px');
    expect(input.style.overflowY).toBe(overflow);
  }
  height.mockClear();
  await delta('No editor measurement');
  expect(height).not.toHaveBeenCalled();
});

it.each(['audible', 'muted', 'quiet', 'chime', 'desktop'] as const)('resolves one current mute chain for completion alerts (%s)', async (mode) => {
  const muted = mode === 'muted' ? [SESSION_ID_2] : [CHILD_SESSION_ID];
  localStorage.setItem(sessionState.SESSION_STATE_STORAGE_KEY, JSON.stringify({ muted }));
  const child = session({ title: 'Visible worker', parent_id: SESSION_ID_2 });
  await mount('side', false, { session: child, sessions: [child, session({ id: SESSION_ID_2 })] });
  const foreground = mode === 'chime' || mode === 'quiet';
  vi.spyOn(document, 'hidden', 'get').mockReturnValue(!foreground);
  if (foreground) await act(async () => { window.dispatchEvent(new Event('focus')); });
  if (mode === 'desktop' || mode === 'quiet') vi.spyOn(sounds, 'soundEnabled').mockReturnValue(false);
  const resolve = vi.spyOn(sessionState, 'isSessionSilenced');
  const sound = vi.spyOn(sounds, 'playSoundForPreferences').mockReturnValue(true);
  const notify = vi.spyOn(nativeNotify, 'sendDesktopNotification').mockResolvedValue({
    status: 'sent', content: { title: 'Done', body: '' },
  });
  await publish({ type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 });
  if (mode === 'quiet') expect(resolve).not.toHaveBeenCalled();
  else {
    expect(resolve).toHaveBeenCalledOnce();
    expect(resolve).toHaveReturnedWith(mode === 'muted');
  }
  const chime = mode === 'audible' || mode === 'chime';
  const desktop = mode === 'audible' || mode === 'desktop';
  expect(sound).toHaveBeenCalledTimes(chime ? 1 : 0);
  expect(notify).toHaveBeenCalledTimes(desktop ? 1 : 0);
  if (chime) expect(sound).toHaveBeenCalledWith('agent', expect.anything());
  if (desktop) expect(notify).toHaveBeenCalledWith('agent', { sessionTitle: 'Visible worker' });
});

it('reuses parent, root and workspace membership between edits but still resolves each running owner', async () => {
  const resolve = vi.spyOn(access, 'rootSessionIdFor');
  const parent = vi.spyOn(workers, 'workerParentId');
  const running = vi.spyOn(background, 'sameWorkspaceRunningIdsFor');
  await mount();
  const initial = running.mock.calls.at(-1)![0].boardSessionIds;
  expect(initial).toEqual(new Set([SESSION_ID, SESSION_ID_2, CHILD_SESSION_ID]));
  expect(resolve).toHaveReturnedWith(SESSION_ID);
  expect(parent).toHaveReturnedWith(null);
  resolve.mockClear();
  parent.mockClear();
  running.mockClear();
  for (let i = 1; i <= 12; i++) await edit('e'.repeat(i));
  expect(resolve).not.toHaveBeenCalled();
  expect(parent).not.toHaveBeenCalled();
  expect(running.mock.calls.length).toBeGreaterThanOrEqual(12);
  expect(running.mock.calls.every(([args]) => args.boardSessionIds === initial)).toBe(true);
  await delta('Partial output');
  expect(one('.workbench-scroll').textContent).toContain('Partial output');
  expect(field().value).toBe('e'.repeat(12));
  expect(resolve).not.toHaveBeenCalled();
  expect(running.mock.calls.at(-1)![0].boardSessionIds).toBe(initial);
  await publish({ type: 'session_created', session_id: SESSION_ID, parent_id: SESSION_ID_2,
    workspace_path: '/work/demo', mode: 'build', model_id: 'test', title: 'Reclassified', created_at: NOW + 10 });
  expect(field()).toBeNull();
  expect(one('.worker-transcript').textContent).toContain('View only');
  expect(parent).toHaveReturnedWith(SESSION_ID_2);
  expect(resolve).toHaveReturnedWith(SESSION_ID_2);
  expect(running.mock.calls.at(-1)![0].boardSessionIds).not.toBe(initial);
  await publish({ type: 'session_created', session_id: SESSION_ID, parent_id: null,
    workspace_path: '/work/demo', mode: 'build', model_id: 'test', title: 'Primary', created_at: NOW + 20 });
  expect(field()).not.toBeNull();
  expect(one('.worker-transcript')).toBeNull();
  expect(resolve).toHaveLastReturnedWith(SESSION_ID);
});

it.each(['missing', 'contradictory'])('keeps %s worker ancestry read-only with no inherited authorization', async (scenario) => {
  const worker = session({ parent_id: SESSION_ID_2, title: 'Investigate', updated_at: NOW });
  const sessions = scenario === 'missing' ? [worker] : [
    session({ parent_id: null, updated_at: NOW + 10 }), worker, session({ id: SESSION_ID_2 }),
  ];
  access.saveAccessModes({ [SESSION_ID]: 'acceptAll', [SESSION_ID_2]: 'acceptAll' });
  await mount('side', false, { session: session(), sessions });
  expect(one('.worker-transcript').textContent).toContain('View only');
  expect(field()).toBeNull();
  await publish({ type: 'permission_requested', request: {
    id: 'review-first', session_id: SESSION_ID, action: 'edit', target: 'src/main.rs',
  } });
  expect(one('.permission-dialog').textContent).toContain('src/main.rs');
  expect(one('.permission-dialog').textContent).not.toMatch(/Accept all in this chat|Always allow/i);
  expect(host.invoke.mock.calls.some(([name]) => name === 'reply_permission')).toBe(false);
});

it('moves keyboard focus across chat regions and announces only loaded prompt positions', async () => {
  await mount('side', false, {
    busy: false, running_session_id: null, running_session_ids: [],
    messages: [userMessage(MESSAGE_ID, 'Private original', NOW), userMessage(MESSAGE_ID_2, 'Sensitive revision', NOW + 2)],
  });
  const scroller = one('.workbench-scroll');
  const cards = Array.from(scroller.querySelectorAll('article[data-turn-id]'));
  expect(scroller.getAttribute('role')).toBe('region');
  expect(scroller.getAttribute('aria-keyshortcuts')).toBe('F6 Shift+F6');
  expect(cards.map((row) => row.getAttribute('aria-label'))).toEqual(['Turn 1 of 2 loaded', 'Turn 2 of 2 loaded']);
  const status = () => Array.from(document.querySelectorAll('[role="status"]')).map((row) => row.textContent);
  const press = async (key: string, options: KeyboardEventInit = {}) => {
    const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options });
    await act(async () => { document.activeElement?.dispatchEvent(event); });
    expect(event.defaultPrevented).toBe(true);
  };
  await act(async () => { field().focus(); });
  await press('F6', { shiftKey: true });
  expect(document.activeElement).toBe(scroller);
  const previous = () => press('[', { ctrlKey: true, altKey: true, code: 'BracketLeft' });
  const next = () => press(']', { ctrlKey: true, altKey: true, code: 'BracketRight' });
  scroller.scrollTo = vi.fn();
  await previous();
  expect(status()).toContain('Prompt 2 of 2 loaded');
  expect(status().join(' ')).not.toMatch(/Private original|Sensitive revision/);
  expect(cards[1].getAttribute('aria-current')).toBe('true');
  await previous();
  await previous();
  expect(status()).toContain('Prompt 1 of 2 loaded');
  expect(cards[0].getAttribute('aria-current')).toBe('true');
  expect(cards[1].hasAttribute('aria-current')).toBe(false);
  await next();
  await next();
  expect(scroller.scrollTo).toHaveBeenCalledTimes(1);
  expect(status()).toContain('Latest message');
  expect(scroller.querySelector('article[aria-current]')).toBeNull();
  await press('F6');
  expect(document.activeElement).toBe(field());
  expect(host.sidebar).not.toHaveBeenCalled();
});

it('does not rescan, rehash or remount opened prompts while typing and streaming', async () => {
  const text = 'A long instruction\n'.repeat(72);
  const digest = vi.spyOn(recordings, 'attachmentDigest');
  const controls = vi.spyOn(PromptFolds.prototype, 'bind');
  const reconcile = vi.spyOn(PromptFolds.prototype, 'reconcile');
  await mount('side', false, {
    messages: [userMessage(MESSAGE_ID, text, NOW), userMessage(CHILD_SESSION_ID, 'Working', NOW + 1)],
  });
  expect(digest).not.toHaveBeenCalled();
  const button = one('.turn-fold-toggle');
  await act(async () => button.click());
  expect(button.textContent).toBe('Show less');
  expect(digest).toHaveBeenCalledExactlyOnceWith(text);
  digest.mockClear();
  controls.mockClear();
  reconcile.mockClear();
  for (let i = 0; i < 16; i++) await delta('piece ' + i + ' ');
  await edit('Still reading');
  expect(controls).not.toHaveBeenCalled();
  expect(digest).not.toHaveBeenCalled();
  expect(reconcile).not.toHaveBeenCalled();
  expect(one('.turn-fold-toggle')).toBe(button);
  expect(button.textContent).toBe('Show less');
  expect(one('.workbench-scroll').textContent).toContain('piece 15');
  expect(field().value).toBe('Still reading');
});
