// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, DictationEvent, WorkspaceSnapshot } from '../contract';
import { loadPromptHistory, savePromptHistory } from '../lib/drafts';
import { model, session, snapshot, SESSION_ID, SESSION_ID_2 } from './fixtures';

type Voice = { onmessage: (event: DictationEvent) => void };
const bridge = vi.hoisted(() => ({
  invoke: vi.fn(),
  event: null as ((event: { payload: AgentEvent }) => void) | null,
}));
vi.mock('@tauri-apps/api/core', () => ({
  invoke: bridge.invoke,
  Channel: class {
    constructor(readonly onmessage: Voice['onmessage']) {}
  },
}));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof bridge.event) => {
    if (name === 'agent-event') bridge.event = receive;
    return () => {};
  },
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const originalScroll = Element.prototype.scrollIntoView;
let root: Root;
let container: HTMLDivElement;
const begin = vi.fn<() => Promise<string>>();
const stop = vi.fn<() => Promise<void>>();
const calls = (name: string) => bridge.invoke.mock.calls.filter(([key]) => key === name).map(([, args]) => args);

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  bridge.event = null;
  begin.mockReset().mockResolvedValue('recording');
  stop.mockReset().mockResolvedValue(undefined);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = originalScroll;
  vi.useRealTimers();
  vi.unstubAllGlobals();
  localStorage.clear();
  for (const key of ['send_prompt', 'send_prompt_to_session', 'steer_prompt', 'steer_session_prompt',
    'run_session_shell', 'invoke_mcp_prompt', 'new_session', 'change_session_directory', 'cancel_turn']) {
    expect(calls(key)).toEqual([]);
  }
});

async function mount(overrides: Partial<WorkspaceSnapshot> = {}) {
  const sessions = [session(), session({ id: SESSION_ID_2, title: 'Another conversation' })];
  const view = snapshot({ sessions,
    models: [model({ input_media: { pdf: 'native', images: [] } })], ...overrides });
  bridge.invoke.mockReset().mockImplementation(async (name: string, args?: { sessionId: string }) => {
    switch (name) {
      case 'bootstrap': return view;
      case 'load_session': return { ...view, session: sessions.find((row) => row.id === args?.sessionId) };
      case 'begin_dictation': return begin();
      case 'end_dictation': return stop();
      case 'get_home_overview': return { workspace_path: view.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: ['src/lib.rs'], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected fixture request');
    }
  });
  await act(async () => root.render(createElement(App)));
}

const input = () => container.querySelector<HTMLTextAreaElement>('.composer-input')!;
const click = (selector: string) => act(async () => document.querySelector<HTMLElement>(selector)!.click());
const controls = () => document.querySelector('.composer-dictation');
const voice = () => calls('begin_dictation').at(-1).events as Voice;
const emit = (event: DictationEvent, target = voice()) => act(async () => target.onmessage(event));
const ready = () => emit({ type: 'ready' });
const final = (text: string, target = voice()) => emit({ type: 'finished', text }, target);
const press = (key: string, target: EventTarget = input(), opts: KeyboardEventInit = {}) => act(async () => {
  target.dispatchEvent(new KeyboardEvent('keydown', { key, ...opts, bubbles: true, cancelable: true }));
});
const type = (text: string) => act(async () => {
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(input(), text);
  input().dispatchEvent(new Event('input', { bubbles: true }));
});
const select = (start: number, end = start) => act(async () => {
  input().focus();
  input().setSelectionRange(start, end, 'backward');
  input().dispatchEvent(new Event('select', { bubbles: true }));
});
const start = async () => {
  await click('.composer-plus');
  await press('End', document.activeElement!);
  expect(document.activeElement?.textContent).toMatch(/^Dictate/);
  await act(async () => (document.activeElement as HTMLElement).click());
};
const tick = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });

it('discloses the dictation key only on applicable drafts and refuses synthetic microphone input', async () => {
  await mount();
  await type('my phrase');
  await select(1, 6);
  const key = () => input().getAttribute('aria-keyshortcuts') ?? '';
  expect(key()).toContain('Control+Shift+M');
  expect(input().title).toContain('Ctrl+Shift+M');
  expect(input().title).toContain('hold to talk');
  const m = { code: 'KeyM', ctrlKey: true, shiftKey: true };
  await press('M', input(), m);
  expect(calls('begin_dictation')).toEqual([]);
  await click('.composer-plus');
  expect(document.querySelector('.plus-menu')?.textContent).toContain('Ctrl+Shift+M');
  expect(key()).not.toContain('Control+Shift+M');
  await press('Escape', document.activeElement!);
  await start();
  await ready();
  expect(document.activeElement?.getAttribute('aria-keyshortcuts')).toBe('Control+Shift+M');
  await press('M', document.activeElement!, m);
  expect(calls('end_dictation')).toEqual([]);
  await press('Escape', document.activeElement!);
  expect(calls('end_dictation')).toEqual([{ id: 'recording', cancel: true }]);
  expect(input().value).toBe('my phrase');
  await type('/secret TEST');
  expect(key()).not.toContain('Control+Shift+M');
  expect(input().title).not.toContain('Ctrl+Shift+M');
});

it('starts only on activation, replaces the exact selection once and never dispatches a spoken command', async () => {
  await mount();
  await type('replace me');
  await select(0, 10);
  await click('.composer-plus');
  await press('End', document.activeElement!);
  expect(document.activeElement?.textContent).toMatch(/^Dictate/);
  expect(begin).not.toHaveBeenCalled();
  await act(async () => (document.activeElement as HTMLElement).click());
  expect(calls('begin_dictation')).toEqual([{ expectedWorkspace: '/work/demo', events: expect.anything() }]);
  expect(controls()?.textContent).toContain('Starting');
  expect(document.querySelector<HTMLButtonElement>('.composer-send')?.disabled).toBe(true);
  await act(async () => { window.dispatchEvent(new Event('blur')); });
  await ready();
  expect(controls()?.textContent).toContain('Listening');
  expect(document.activeElement?.getAttribute('aria-label')).toBe('Finish dictation');
  await click('[aria-label="Finish dictation"]');
  expect(calls('end_dictation')).toEqual([{ id: 'recording', cancel: false }]);
  expect(controls()?.textContent).toContain('Finishing');
  await final('/new @src/lib.rs');
  await final('duplicate');
  expect(input().value).toBe('/new @src/lib.rs');
  expect(document.activeElement).toBe(input());
  expect(input().selectionStart).toBe(input().value.length);
  expect(document.querySelector('.composer-popup')).toBeNull();
  expect(controls()).toBeNull();
  expect(loadPromptHistory()).toEqual([]);
  expect(calls('new_session')).toEqual([]);
});

it('cancels an early request on Escape and ignores all its events even during a later finish', async () => {
  let resolve!: (id: string) => void;
  begin.mockReturnValueOnce(new Promise<string>((done) => { resolve = done; }));
  await mount({ session: null });
  await type('One');
  await start();
  const first = voice();
  await press('Escape', window);
  expect(controls()).toBeNull();
  expect(document.activeElement).toBe(input());
  await start();
  await ready();
  await act(async () => resolve('earlier'));
  await final('never insert', first);
  expect(calls('end_dictation')).toEqual([{ id: 'earlier', cancel: true }]);
  await click('[aria-label="Cancel dictation"]');
  await final('late');
  expect(calls('end_dictation').at(-1)).toEqual({ id: 'recording', cancel: true });
  expect(input().value).toBe('One');
});

it('finishes once if ready arrives before the native id and declines duplicate submits', async () => {
  let resolve!: (id: string) => void;
  begin.mockReturnValueOnce(new Promise<string>((done) => { resolve = done; }));
  await mount();
  await start();
  await ready();
  await click('[aria-label="Finish dictation"]');
  await press('Enter', input(), { ctrlKey: true });
  expect(stop).not.toHaveBeenCalled();
  await act(async () => resolve('late-id'));
  expect(calls('end_dictation')).toEqual([{ id: 'late-id', cancel: false }]);
  await final('Hello');
  expect(input().value).toBe('Hello');
});

it('keeps the original draft through preparation and finalization timeouts and limits listening to one minute', async () => {
  await mount();
  await type('Guard');
  vi.useFakeTimers();
  await start();
  await tick(45_000);
  expect(controls()?.textContent).toContain('too long to start');
  expect(calls('end_dictation')).toEqual([{ id: 'recording', cancel: true }]);
  await click('[aria-label="Dismiss dictation message"]');
  await start();
  await ready();
  await tick(59_000);
  expect(controls()?.textContent).toContain('0:59');
  await tick(1_000);
  expect(calls('end_dictation').at(-1)).toEqual({ id: 'recording', cancel: false });
  await tick(12_000);
  expect(controls()?.textContent).toContain('shorter phrase');
  await final('too late');
  expect(input().value).toBe('Guard');
});

it('keeps speech in the draft, spacing around words while respecting nearby whitespace', async () => {
  await mount();
  await type('startend');
  await select(5);
  await start();
  await ready();
  await final('  middle  ');
  expect(input().value).toBe('start middle end');
  expect(input().selectionStart).toBe('start middle '.length);
  await select(6, 12);
  await start();
  await ready();
  await final('one\r\ntwo');
  expect(input().value).toBe('start one\ntwo end');
  await select(0, input().value.length);
  await start();
  await ready();
  await final('!pwd @src/lib.rs');
  expect(input().value).toBe('!pwd @src/lib.rs');
  expect(document.querySelector('.composer-popup, .shell-composer')).toBeNull();
});

it('discards a take across session changes, even after returning to the original draft and selection', async () => {
  await mount();
  await type('Original');
  await start();
  await ready();
  await click('.session-row[data-session-id="' + SESSION_ID_2 + '"]');
  expect(controls()).toBeNull();
  expect(input().value).toBe('');
  await click('.session-row[data-session-id="' + SESSION_ID + '"]');
  await select(8);
  await final('stale');
  expect(input().value).toBe('Original');
  expect(calls('end_dictation')).toEqual([{ id: 'recording', cancel: true }]);
});

it('drops a take immediately on edits, a moved caret or another focused field', async () => {
  await mount();
  await type('Draft');
  await start();
  await ready();
  await type('Changed');
  await type('Draft');
  await final('edited');
  expect(input().value).toBe('Draft');
  await start();
  await ready();
  await select(0);
  await final('moved');
  expect(input().value).toBe('Draft');
  await start();
  await ready();
  const secret = document.createElement('input');
  secret.type = 'password';
  container.appendChild(secret);
  await act(async () => secret.focus());
  await final('private');
  expect(secret.value).toBe('');
  expect(document.activeElement).toBe(secret);
  expect(input().value).toBe('Draft');
  expect(calls('end_dictation')).toEqual(Array(3).fill({ id: 'recording', cancel: true }));
});

it('lets cancellation override Finish on blur and drops a pending request on unmount', async () => {
  await mount();
  await start();
  await ready();
  await click('[aria-label="Finish dictation"]');
  expect(document.activeElement?.getAttribute('aria-label')).toBe('Cancel dictation');
  await act(async () => { window.dispatchEvent(new Event('blur')); });
  await final('late');
  expect(input().value).toBe('');
  expect(controls()).toBeNull();
  await act(async () => { window.dispatchEvent(new Event('focus')); });
  await start();
  await act(async () => root.render(null));
  await ready();
  await final('closed');
  expect(calls('end_dictation')).toEqual([
    { id: 'recording', cancel: false },
    { id: 'recording', cancel: true },
    { id: 'recording', cancel: true },
  ]);
});

it('shows safe device guidance, redacts arbitrary failures and can retry after each terminal state', async () => {
  await mount();
  begin.mockRejectedValueOnce('Internal error: fixture-only-path');
  await start();
  expect(controls()?.textContent).toContain('unavailable');
  expect(document.body.textContent).not.toContain('fixture-only-path');
  await press('Escape', document.activeElement!);
  expect(controls()).toBeNull();
  await start();
  const message = 'Check the default microphone and Windows microphone privacy settings.';
  await emit({ type: 'failed', message });
  expect(controls()?.textContent).toContain(message);
  await click('[aria-label="Dismiss dictation message"]');
  await start();
  await emit({ type: 'cancelled' });
  expect(controls()).toBeNull();
  expect(stop).not.toHaveBeenCalled();
  await start();
  await ready();
  stop.mockRejectedValueOnce('Unexpected OS error');
  await click('[aria-label="Finish dictation"]');
  expect(controls()?.textContent).toContain('unavailable');
  expect(document.body.textContent).not.toContain('Unexpected OS error');
  await final('stale');
  expect(input().value).toBe('');
  expect(calls('end_dictation')).toEqual([
    { id: 'recording', cancel: false },
    { id: 'recording', cancel: true },
  ]);
});

it('never offers the microphone on secret commands and declines unsafe or out-of-order results', async () => {
  await mount();
  for (const text of ['/secret TEST', '/co', '/connect']) {
    await type(text);
    await click('.composer-plus');
    expect(document.querySelector('.plus-menu')?.textContent).not.toContain('Dictate');
    await press('Escape', document.activeElement!);
  }
  expect(begin).not.toHaveBeenCalled();
  await type('');
  await start();
  await final('missing ready');
  expect(controls()?.textContent).toContain('unavailable');
  await click('[aria-label="Dismiss dictation message"]');
  for (const text of ['/secret TEST', '/connect', ' ', 'x\u202ey', '語'.repeat(5500)]) {
    await start();
    await ready();
    await final(text);
    expect(controls()?.textContent).toContain('could not be inserted');
    expect(input().value).toBe('');
    await click('[aria-label="Dismiss dictation message"]');
  }
});

async function linkedFile() {
  const pdf = '%PDF-1.4\n%%EOF';
  vi.stubGlobal('FileReader', class {
    result = 'data:application/pdf;base64,' + btoa(pdf);
    onload?: () => void;
    readAsDataURL() { queueMicrotask(() => this.onload?.()); }
  });
  await act(async () => {
    const file = new File([pdf], 'fixture.pdf', { type: 'application/pdf' });
    const event = new Event('paste', { bubbles: true, cancelable: true });
    Object.defineProperty(event, 'clipboardData', { value: { files: [file], types: ['Files'] } });
    input().dispatchEvent(event);
  });
  await type('Read now');
  await select(5);
  await click('[aria-label="Mention @fixture.pdf"]');
  const before = 'Read @fixture.pdf now';
  expect(input().value).toBe(before);
  return before;
}

it('keeps file mentions, native undo and prompt history independent of dictated words', async () => {
  savePromptHistory(['Previous prompt']);
  await mount();
  const before = await linkedFile();
  await select(0, 4);
  await start();
  await ready();
  await final('Please review');
  const after = 'Please review @fixture.pdf now';
  expect(input().value).toBe(after);
  const history = (text: string, inputType: 'historyUndo' | 'historyRedo') => act(async () => {
    input().dispatchEvent(new InputEvent('beforeinput', { inputType, bubbles: true }));
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(input(), text);
    input().dispatchEvent(new InputEvent('input', { inputType, bubbles: true }));
  });
  await history(before, 'historyUndo');
  expect(input().value).toBe(before);
  await history(after, 'historyRedo');
  await select(after.length);
  await press('ArrowUp');
  expect(input().value).toBe(after);
  expect(input().selectionStart).toBe(after.length);
  await select(0);
  await press('ArrowUp');
  expect(input().value).toBe('Previous prompt');
  await press('ArrowDown');
  expect(input().value).toBe(after);
  await click('[aria-label="Remove fixture.pdf"]');
  expect(input().value).toBe('Please review now');
  expect(loadPromptHistory()).toEqual(['Previous prompt']);
});

it('can undo only the dictated replacement and restore the exact attachment link and selection', async () => {
  await mount();
  const before = await linkedFile();
  await select(5, 17);
  await start();
  await ready();
  await final('the report');
  expect(input().value).toBe('Read the report now');
  await click('.composer-dictation-undo');
  expect(input().value).toBe(before);
  expect([input().selectionStart, input().selectionEnd, input().selectionDirection]).toEqual([5, 17, 'backward']);
  expect(document.activeElement).toBe(input());
  expect(document.querySelector('.composer-dictation-undo')).toBeNull();
  await click('[aria-label="Remove fixture.pdf"]');
  expect(input().value).toBe('Read now');
});

it('expires targeted undo on a moved caret, intervening edits and a chat switch', async () => {
  await mount();
  const undo = () => document.querySelector('.composer-dictation-undo');
  const dictate = async (text: string) => {
    await start();
    await ready();
    await final(text);
    expect(undo()).not.toBeNull();
  };
  await dictate('First');
  await select(0);
  expect(undo()).toBeNull();
  await dictate('Second');
  await type('User edit');
  expect(undo()).toBeNull();
  await dictate('Third');
  await click('.session-row[data-session-id="' + SESSION_ID_2 + '"]');
  expect(undo()).toBeNull();
  await click('.session-row[data-session-id="' + SESSION_ID + '"]');
  expect(input().value).toBe('User edit Third');
  expect(undo()).toBeNull();
});
