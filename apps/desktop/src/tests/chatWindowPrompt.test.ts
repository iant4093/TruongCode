// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ChatWindow } from '../components/ChatWindow';
import type { ChatWindowSnapshot } from '../contract';
import { chatPromptError, validChatSnapshot } from '../lib/chatWindow';
import { MESSAGE_ID, MESSAGE_ID_2, NOW, SESSION_ID, SESSION_ID_2 } from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(), prompt: vi.fn(), subscribe: vi.fn(), read: vi.fn(), listen: vi.fn(),
}));
vi.mock('@tauri-apps/api/core', () => ({
  invoke: host.invoke,
  Channel: class { constructor(public onmessage: (value: unknown) => void) {} },
}));
vi.mock('@tauri-apps/api/event', () => ({ listen: host.listen }));

const data: ChatWindowSnapshot = {
  session_id: SESSION_ID, created_at: NOW, title: 'Separate window', model_id: 'model', mode: 'build',
  busy: false, truncated: false, messages: [], send_token: MESSAGE_ID,
};
const next = { ...data, send_token: MESSAGE_ID_2, model_id: 'next-model' };
const busy = { ...data, send_token: null, busy: true };
let root: Root;
let container: HTMLDivElement;
const field = () => container.querySelector('textarea')!;
const button = (name: string) => [...container.querySelectorAll('button')].find((el) => el.textContent === name)!;
const send = () => button('Send');
const mount = async () => {
  await act(async () => root.render(createElement(StrictMode, {}, createElement(ChatWindow))));
  expect(host.subscribe).toHaveBeenCalledOnce();
};
const change = (value: string) => act(async () => {
  field().focus();
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field(), value);
  field().dispatchEvent(new Event('input', { bubbles: true }));
});
const enter = (options: KeyboardEventInit = {}) => act(async () => {
  field().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true, ...options }));
});
const dirty = () => act(async () => host.subscribe.mock.calls.at(-1)![0].onmessage(null));
const tick = () => act(async () => { await vi.advanceTimersByTimeAsync(300); });
const refresh = () => act(async () => { window.dispatchEvent(new Event('focus')); });
const visibility = (state: DocumentVisibilityState) => act(async () => {
  vi.spyOn(document, 'visibilityState', 'get').mockReturnValue(state);
  document.dispatchEvent(new Event('visibilitychange'));
});
const click = (el: HTMLElement) => act(async () => el.click());

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('navigator', { platform: 'MacIntel' });
  for (const key of ['getItem', 'setItem', 'removeItem', 'clear'] as const) vi.spyOn(Storage.prototype, key);
  host.prompt.mockReset().mockResolvedValue(undefined);
  host.subscribe.mockReset().mockResolvedValue(data);
  host.read.mockReset().mockResolvedValue(data);
  host.invoke.mockReset().mockImplementation(async (name, args) => {
    if (name === 'subscribe_chat_window') return host.subscribe(args.updates);
    if (name === 'read_chat_window') return host.read();
    if (name === 'chat_window_prompt') return host.prompt(args);
    throw new Error('Unexpected command');
  });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  for (const key of ['getItem', 'setItem', 'removeItem', 'clear'] as const) {
    expect(Storage.prototype[key]).not.toHaveBeenCalled();
  }
  expect(host.listen).not.toHaveBeenCalled();
  for (const [name, args] of host.invoke.mock.calls) {
    if (name === 'subscribe_chat_window') expect(Object.keys(args)).toEqual(['updates']);
    else if (name === 'chat_window_prompt') expect(Object.keys(args).sort()).toEqual(['text', 'token']);
    else {
      expect(name).toBe('read_chat_window');
      expect(args).toBeUndefined();
    }
  }
  vi.restoreAllMocks();
});

it.each(['busy', 'consumed'])('returns to the focused prompt after a %s snapshot', async status => {
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  host.read.mockResolvedValueOnce(status === 'busy' ? busy : data).mockResolvedValueOnce(next);
  await mount();
  expect(document.activeElement).toBe(field());
  const first = field();
  await change('Question');
  await enter();
  expect(field()).toBeNull();
  expect(host.prompt.mock.calls).toEqual([[{ token: MESSAGE_ID, text: 'Question' }]]);
  await refresh();
  expect(field()).not.toBe(first);
  expect(document.activeElement).toBe(field());
  expect(field().value).toBe('');
  field().blur();
  await refresh();
  expect(document.activeElement).toBe(document.body);
  expect(host.prompt).toHaveBeenCalledOnce();
});

it('waits for a clean snapshot before offering initial focus', async () => {
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  let ready!: (result: ChatWindowSnapshot) => void;
  host.subscribe.mockReturnValueOnce(new Promise<ChatWindowSnapshot>(done => { ready = done; }));
  await mount();
  await dirty();
  await act(async () => ready(data));
  expect(document.activeElement).toBe(document.body);
  await tick();
  expect(document.activeElement).toBe(field());
  expect(host.prompt).not.toHaveBeenCalled();
});

it.each(['blur', 'pointerdown', 'wheel', 'paste', 'keydown', 'compositionstart', 'focusin', 'background'])(
  'does not claim initial typing after %s', async reason => {
    const active = vi.spyOn(document, 'hasFocus').mockReturnValue(reason !== 'background');
    let ready!: (result: ChatWindowSnapshot) => void;
    host.subscribe.mockReturnValueOnce(new Promise<ChatWindowSnapshot>(done => { ready = done; }));
    await mount();
    if (reason === 'blur') window.dispatchEvent(new Event('blur'));
    else if (reason !== 'background') document.body.dispatchEvent(new Event(reason, { bubbles: true }));
    await act(async () => ready(data));
    active.mockReturnValue(true);
    await refresh();
    expect(document.activeElement).toBe(document.body);
    expect(field().value).toBe('');
    expect(host.prompt).not.toHaveBeenCalled();
  },
);

it.each(['reader', 'busy', 'switched', 'elsewhere', 'closed', 'selection', 'dialog', 'navigation', 'scroll'])(
  'does not steal focus from a %s state when a prompt becomes ready', async reason => {
    vi.spyOn(document, 'hasFocus').mockReturnValue(true);
    if (reason === 'reader' || reason === 'busy') {
      host.subscribe.mockResolvedValueOnce(reason === 'reader' ? { ...data, send_token: null } : busy);
      await mount();
    } else {
      host.read.mockResolvedValueOnce(busy);
      await mount();
      await change('Question');
      if (reason === 'elsewhere') send().focus();
      await click(send());
      expect(field()).toBeNull();
      if (reason === 'switched') window.dispatchEvent(new Event('blur'));
      if (reason === 'closed') {
        host.read.mockResolvedValueOnce({ ...data, send_token: null });
        await refresh();
      }
      const log = container.querySelector<HTMLElement>('.chat-window-log')!;
      if (reason === 'navigation') {
        log.focus();
        log.blur();
      }
      if (reason === 'scroll') log.dispatchEvent(new Event('wheel', { bubbles: true }));
      if (reason === 'selection') document.getSelection()!.selectAllChildren(log);
      if (reason === 'dialog') {
        const modal = document.createElement('dialog');
        modal.open = true;
        container.appendChild(modal);
      }
    }
    host.read.mockResolvedValueOnce(next);
    await refresh();
    expect(field().value).toBe('');
    expect(document.activeElement).not.toBe(field());
    expect(host.prompt).toHaveBeenCalledTimes(['reader', 'busy'].includes(reason) ? 0 : 1);
    document.getSelection()?.removeAllRanges();
  },
);

const status = () => container.querySelector('#chat-prompt-note')!.textContent;
function transfer(action: 'paste' | 'drop' | 'dragover', data: object) {
  const event = new Event(action, { bubbles: true, cancelable: true });
  Object.defineProperty(event, action === 'paste' ? 'clipboardData' : 'dataTransfer', { value: data });
  act(() => { field().dispatchEvent(event); });
  return event.defaultPrevented;
}

it.each(['/inspect first details', '/demo_1:repo-check quoted title', '/cd src', '!pwd', '  /review 📗\n@file  '])(
  'explains and sends the exact literal %s without looking up a command', async text => {
    await mount();
    await change(text);
    expect(status()).toContain('sent as plain text');
    expect(status()).toContain('workbench');
    expect(send().disabled).toBe(false);
    expect(host.prompt).not.toHaveBeenCalled();
    await enter();
    expect(host.prompt.mock.calls).toEqual([[{ token: MESSAGE_ID, text }]]);
  },
);

it('keeps ordinary paths, prose and private messages out of the command hint', async () => {
  await mount();
  for (const text of ['use /review', '/tmp/src/main.rs tests', '//server/share', '/app.ts', '/usr/local',
    '/C:/example', '/https://example.com', 'C:\\work\\src', '/var/lib:1', 'Hello!']) {
    await change(text);
    expect(status()).toBe('');
    expect(send().disabled).toBe(false);
  }
  for (const text of ['/secret inline', '/connect', '/side secret', '/goal check', '/btw check']) {
    await change(text);
    expect(status()).toContain('workbench');
    expect(status()).not.toContain('sent as plain text');
    expect(send().disabled).toBe(true);
  }
  expect(host.prompt).not.toHaveBeenCalled();
});

it('keeps changed routes, failures, unavailable readers and blocking input errors ahead of detached hints', async () => {
  await mount();
  await change('/inspect example');
  host.read.mockResolvedValueOnce(next).mockResolvedValueOnce(next);
  await refresh();
  expect(status()).toContain('Chat changed');
  expect(transfer('paste', { types: ['Files'] })).toBe(true);
  expect(status()).toContain('Chat changed');
  host.prompt.mockRejectedValueOnce(new Error('private'));
  await click(send());
  expect(status()).toContain('Could not send');
  expect(transfer('drop', { types: ['Files'] })).toBe(true);
  expect(status()).toContain('Could not send');
  await change('/inspect ' + 'a'.repeat(65536));
  expect(transfer('paste', { types: ['Files'] })).toBe(true);
  expect(status()).toContain('64 KiB');
  await change('/inspect edited');
  expect(status()).toContain('sent as plain text');
  host.read.mockResolvedValueOnce(busy);
  await refresh();
  expect(transfer('drop', { types: ['Files'] })).toBe(true);
  expect(status()).toContain('Wait for this turn');
  expect(host.prompt).toHaveBeenCalledOnce();
});

it.each(['paste', 'drop'] as const)('rejects file-bearing %s without opening an item or replacing a selection', async action => {
  await mount();
  const draft = 'Review my text';
  await change(draft);
  field().setSelectionRange(2, 8, 'backward');
  const read = vi.fn(() => { throw new Error('Do not inspect files or fallback text'); });
  for (const payload of [
    { types: ['text/plain', 'Files'], getData: read },
    { items: [{ kind: 'string' }, { kind: 'file', getAsFile: read }], getData: read },
    { files: { length: 1, get 0() { return read(); } }, getData: read },
  ]) {
    if (action === 'drop') expect(transfer('dragover', payload)).toBe(true);
    expect(transfer(action, payload)).toBe(true);
    expect(status()).toContain('workbench');
    expect(status()).toContain('files');
    expect([field().value, field().selectionStart, field().selectionEnd, field().selectionDirection])
      .toEqual([draft, 2, 8, 'backward']);
    expect(document.activeElement).toBe(field());
    expect(read).not.toHaveBeenCalled();
    expect(host.prompt).not.toHaveBeenCalled();
  }
  const plain = { types: ['text/plain'], items: [{ kind: 'string' }], getData: read };
  if (action === 'drop') expect(transfer('dragover', plain)).toBe(false);
  expect(transfer(action, plain)).toBe(false);
  expect(read).not.toHaveBeenCalled();
  await change('Review new text');
  expect(status()).toBe('');
  await click(send());
  expect(host.prompt.mock.calls).toEqual([[{ token: MESSAGE_ID, text: 'Review new text' }]]);
});

it('accepts null or absent reader capabilities and requires an exact idle UUID when supplied', () => {
  const { send_token, ...reader } = data;
  expect(send_token).toBe(MESSAGE_ID);
  for (const value of [data, reader, busy, { ...reader, send_token: null }]) {
    expect(validChatSnapshot(value, null)).toBe(true);
  }
  for (const value of [
    { ...data, busy: true }, { ...data, plugin: 'unsafe' }, { ...data, send_token: undefined },
    ...[0, false, '', MESSAGE_ID.toUpperCase(), '00000000-0000-0000-0000-000000000000',
      ' ' + MESSAGE_ID, MESSAGE_ID + '\n', MESSAGE_ID + '/other', { token: MESSAGE_ID }]
      .map((token) => ({ ...data, send_token: token })),
  ]) expect(validChatSnapshot(value, null)).toBe(false);
});

it('displays only bounded custom agent labels alongside the effective mode and model', async () => {
  const agent = 'é'.repeat(32);
  for (const invalid of [null, undefined, 5, '', ' ', ' agent', 'agent ', agent + 'x', 'skip\nline', 'skip\rline',
    'skip\u2028line', 'bad\u0000', 'hide\u061c', 'hide\u202e', 'hide\u2068', 'hide\u200f', 'hide\ud800']) {
    expect(validChatSnapshot({ ...data, agent: invalid }, null)).toBe(false);
  }
  const custom = { ...data, agent, mode: 'plan', model_id: 'effective' };
  host.subscribe.mockResolvedValueOnce(custom);
  await mount();
  const route = container.querySelector('.chat-window-model')!;
  expect(route.textContent).toBe(agent + ' · effective · Plan');
  expect(route.getAttribute('title')).toBe(route.textContent);
  expect(send().disabled).toBe(true);
  host.read.mockResolvedValueOnce({ ...custom, agent: 'bad\u2069' });
  await refresh();
  expect(container.textContent).toContain('Chat unavailable');
  expect(container.textContent).not.toContain(agent);
  expect(field()).toBeNull();
});

it('sends one exact literal prompt on Enter, blocks repeats and IME, then refreshes without replay', async () => {
  let finish!: () => void;
  host.prompt.mockReturnValueOnce(new Promise<void>((done) => { finish = done; }));
  host.read.mockResolvedValueOnce(busy);
  await mount();
  expect(container.textContent).toContain('Draft expires on close');
  expect(container.textContent).toContain('Approve in workbench');
  expect(container.innerHTML).not.toContain(MESSAGE_ID);
  const text = '  /review 📗\n@src/example.ts  \n';
  await change(text);
  for (const options of [{ shiftKey: true }, { ctrlKey: true }, { altKey: true }, { metaKey: true },
    { repeat: true }, { isComposing: true }, { keyCode: 229 }]) await enter(options);
  field().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
  await enter();
  await click(send());
  field().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
  expect(host.prompt).not.toHaveBeenCalled();
  await act(async () => {
    field().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    send().click();
  });
  await enter();
  await click(send());
  expect(host.prompt.mock.calls).toEqual([[{ token: MESSAGE_ID, text }]]);
  expect(field().readOnly).toBe(true);
  expect(field().value).toBe(text);
  await act(async () => finish());
  expect(host.read).toHaveBeenCalledOnce();
  expect(field()).toBeNull();
  expect(container.textContent).toContain('Working');
  await refresh(); // A stale response containing the consumed token cannot resurrect the editor.
  expect(field()).toBeNull();
  host.read.mockResolvedValueOnce(next);
  await refresh();
  expect(field().value).toBe('');
  expect(host.prompt).toHaveBeenCalledOnce();
});

it('refuses blank, malformed and oversize drafts and never forwards local secret or provider hints', async () => {
  host.read.mockResolvedValueOnce(busy);
  await mount();
  for (const text of ['\n \t ', 'zero\0byte', '\ud800', '📗'.repeat(16_384) + 'a']) {
    await change(text);
    expect(field().value).toBe(text);
    expect(send().disabled).toBe(true);
    await enter();
  }
  const secret = 'private-do-not-display';
  for (const command of [' /SeCrEt TOKEN=', '/secret ', '/CONNECT=', '\n/connect\t']) {
    await change(command + secret);
    expect(field().value).not.toContain(secret);
    expect(container.innerHTML).not.toContain(secret);
    expect(container.textContent).toContain('Manage secrets and providers');
    expect(send().disabled).toBe(true);
    await enter();
    await click(send());
  }
  expect(host.prompt).not.toHaveBeenCalled();
  const text = '📗'.repeat(16_384);
  expect(chatPromptError(text)).toBeUndefined();
  await change(text);
  await click(send());
  expect(host.prompt.mock.calls).toEqual([[{ token: MESSAGE_ID, text }]]);
});

it('keeps text and selection through errors and route changes until an explicit fresh submission', async () => {
  host.prompt.mockRejectedValueOnce('Private API token and response body');
  host.read.mockResolvedValueOnce(next).mockResolvedValueOnce(busy);
  await mount();
  await change('Keep this draft');
  const el = field();
  el.setSelectionRange(2, 8, 'backward');
  await click(send());
  expect(container.textContent).toContain('Could not send');
  expect(container.textContent).not.toContain('Private API');
  expect(container.textContent).toContain('next-model');
  expect(field()).toBe(el);
  expect([el.selectionStart, el.selectionEnd, el.selectionDirection]).toEqual([2, 8, 'backward']);
  expect(el.value).toBe('Keep this draft');
  await tick();
  expect(host.prompt).toHaveBeenCalledOnce();
  await click(send());
  expect(host.prompt.mock.calls).toEqual([
    [{ token: MESSAGE_ID, text: 'Keep this draft' }], [{ token: MESSAGE_ID_2, text: 'Keep this draft' }],
  ]);
});

it('suspends immediately when dirty, ignores an old pointer press and never queues Enter on a changing route', async () => {
  let done!: (snapshot: ChatWindowSnapshot) => void;
  host.read.mockReturnValueOnce(new Promise((resolve) => { done = resolve; }))
    .mockResolvedValueOnce(next).mockResolvedValueOnce(busy);
  await mount();
  await change('Pending');
  send().dispatchEvent(new Event('pointerdown', { bubbles: true }));
  await dirty();
  expect(send().disabled).toBe(true);
  await enter();
  await tick();
  await dirty();
  await act(async () => done(data));
  expect(send().disabled).toBe(true);
  await enter();
  await tick();
  expect(send().disabled).toBe(false);
  expect(container.textContent).toContain('Chat changed');
  await act(async () => {
    send().dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 }));
  });
  expect(host.prompt).not.toHaveBeenCalled();
  await enter();
  expect(host.prompt.mock.calls).toEqual([[{ token: MESSAGE_ID_2, text: 'Pending' }]]);
});

it('keeps a draft but drops the transcript across reader, busy and mismatched reconnects', async () => {
  await mount();
  await change('Stay here');
  const el = field();
  el.setSelectionRange(1, 3);
  for (const response of [busy, { ...data, send_token: null }, { ...next, session_id: SESSION_ID_2 }]) {
    host.read.mockResolvedValueOnce(response);
    await refresh();
    expect(send().disabled).toBe(true);
    expect(el.readOnly).toBe(true);
    await enter();
  }
  expect(container.textContent).toContain('Chat unavailable');
  expect(container.textContent).not.toMatch(/Separate window|next-model/);
  host.subscribe.mockResolvedValueOnce(next);
  await click(button('Retry connection'));
  expect(field()).toBe(el);
  expect(el.value).toBe('Stay here');
  expect([el.selectionStart, el.selectionEnd]).toEqual([1, 3]);
  expect(send().disabled).toBe(false);
  expect(host.prompt).not.toHaveBeenCalled();
});

it('keeps typing and the exact selection while hidden and requires a new gesture even on the same offer', async () => {
  await mount();
  await change('Take this draft');
  const original = field();
  send().dispatchEvent(new Event('pointerdown', { bubbles: true }));
  await visibility('hidden');
  expect(send().disabled).toBe(true);
  await enter();
  let reply!: (snapshot: ChatWindowSnapshot) => void;
  host.read.mockReturnValueOnce(new Promise<ChatWindowSnapshot>(resolve => { reply = resolve; }));
  await visibility('visible');
  await change('Take this draft with edits');
  original.setSelectionRange(5, 9, 'backward');
  await enter();
  await act(async () => reply(data));
  expect(field()).toBe(original);
  expect([original.selectionStart, original.selectionEnd, original.selectionDirection]).toEqual([5, 9, 'backward']);
  expect(send().disabled).toBe(false);
  await act(async () => { send().dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 })); });
  expect(host.prompt).not.toHaveBeenCalled();
  await enter();
  expect(host.prompt.mock.calls).toEqual([[{ token: MESSAGE_ID, text: 'Take this draft with edits' }]]);
});

it('retires a send press even when a fast hide and return share a React commit', async () => {
  await mount();
  await change('Hold this draft');
  const hidden = vi.spyOn(document, 'hidden', 'get');
  await act(async () => {
    send().dispatchEvent(new Event('pointerdown', { bubbles: true }));
    for (const value of [true, false]) {
      hidden.mockReturnValue(value);
      document.dispatchEvent(new Event('visibilitychange'));
    }
  });
  expect(host.read).toHaveBeenCalledOnce();
  expect(send().disabled).toBe(false);
  await act(async () => { send().dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 })); });
  expect(host.prompt).not.toHaveBeenCalled();
  expect(field().value).toBe('Hold this draft');
});

it('keeps a private draft but suspends submission after the workspace changed while hidden', async () => {
  await mount();
  await change('Review this draft');
  await visibility('hidden');
  await dirty();
  await tick();
  expect(host.read).not.toHaveBeenCalled();
  host.read.mockResolvedValueOnce({ ...data, send_token: null });
  await visibility('visible');
  expect(field().readOnly).toBe(true);
  expect(field().value).toBe('Review this draft');
  await enter();
  expect(host.prompt).not.toHaveBeenCalled();
  host.read.mockResolvedValueOnce(next);
  await refresh();
  expect(container.textContent).toContain('Chat changed');
  expect(host.prompt).not.toHaveBeenCalled();
});
