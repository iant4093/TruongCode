// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import type { PendingSecretRequest } from '../contract';
import { CHILD_SESSION_ID, MESSAGE_ID, NOW, SESSION_ID_2, session, snapshot, userMessage } from './fixtures';

const bridge = vi.hoisted(() => ({
  invoke: vi.fn(), listeners: new Map<string, (event: { payload: unknown }) => void>(),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: bridge.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, fn: (event: { payload: unknown }) => void) => {
    bridge.listeners.set(name, fn);
    return () => bridge.listeners.delete(name);
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const visible = session({ title: 'Current' });
const background = session({ id: SESSION_ID_2, title: 'Background' });
const child = session({ id: CHILD_SESSION_ID, parent_id: background.id, title: 'Worker' });
const first: PendingSecretRequest = {
  id: 'first', session_id: visible.id, name: 'FIRST_DEMO', scope: 'project', call_id: 'call-a', created_at: NOW,
};
const second: PendingSecretRequest = {
  id: 'second', session_id: child.id, name: 'SECOND_DEMO', scope: 'global', call_id: 'call-b', created_at: NOW + 1,
};
const receipt = (request = first, status = 'set', scope = request.scope) => ({
  id: request.id, status, name: request.name, scope,
});
const marker = '  test-only dummy input  ';
const pending = vi.fn();
const save = vi.fn();
const skip = vi.fn();
const stop = vi.fn();
const permission = vi.fn();
const scroll = Object.getOwnPropertyDescriptor(Element.prototype, 'scrollIntoView');
let root: Root;
let container: HTMLElement;
const mount = () => act(async () => root.render(createElement(App)));
const button = (name: string) => container.querySelector<HTMLButtonElement>('.secret-prompt-' + name)!;
const input = () => container.querySelector<HTMLInputElement>('input.secret-prompt-input')!;
const current = () => container.querySelector<HTMLElement>('[data-secret-prompt]')?.dataset.secretId;
const emit = (name: string, payload: unknown) => act(async () => bridge.listeners.get(name)!({ payload }));
const request = (item = first) => emit('secret-requested', item);
const resolve = (payload: unknown) => emit('secret-resolved', payload);
const elapsed = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const click = (name: string) => act(async () => button(name).click());
const type = (value = marker) => act(async () => {
  const field = input();
  field.focus();
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(field, value);
  field.dispatchEvent(new Event('input', { bubbles: true }));
});
const key = (key: string, detail: KeyboardEventInit = {}) => {
  window.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...detail }));
};
function delayed<T = unknown>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => { resolve = done; });
  return { promise, resolve };
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Object.defineProperty(Element.prototype, 'scrollIntoView', { value: vi.fn(), configurable: true });
  localStorage.clear();
  sessionStorage.clear();
  pending.mockReset().mockResolvedValue([]);
  save.mockReset().mockResolvedValue(receipt());
  skip.mockReset().mockResolvedValue(receipt(first, 'skipped'));
  stop.mockReset().mockResolvedValue(true);
  permission.mockReset().mockResolvedValue(true);
  bridge.invoke.mockReset().mockImplementation(async (name: string, args: unknown) => {
    switch (name) {
      case 'bootstrap': return snapshot({
        session: visible, sessions: [visible, background, child], busy: true,
        running_session_id: visible.id, running_session_ids: [visible.id, background.id],
        messages: [userMessage(MESSAGE_ID, 'Demo', NOW, visible.id)],
      });
      case 'get_home_overview': return { workspace_path: '/work/demo', sessions: [], projects: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'list_empty_sessions': case 'pending_questions': return [];
      case 'pending_secret_requests': return pending();
      case 'answer_secret_request': return save(args);
      case 'skip_secret_request': return skip(args);
      case 'stop_session_turn': return stop(args);
      case 'reply_permission': return permission(args);
      default: throw new Error('Unexpected IPC');
    }
  });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  expect(container.innerHTML).not.toContain(marker);
  expect(JSON.stringify([localStorage, sessionStorage])).not.toContain(marker);
  const other = bridge.invoke.mock.calls.filter(([name]) => name !== 'answer_secret_request');
  expect(JSON.stringify(other)).not.toContain(marker);
  expect(other.some(([name]) => ['cancel_turn', 'send_prompt', 'answer_question', 'skip_question'].includes(name))).toBe(false);
  act(() => root.unmount());
  container.remove();
  if (scroll) Object.defineProperty(Element.prototype, 'scrollIntoView', scroll);
  else Reflect.deleteProperty(Element.prototype, 'scrollIntoView');
  vi.useRealTimers();
  vi.unstubAllGlobals();
  localStorage.clear();
  sessionStorage.clear();
});

describe('Masked field menu ownership', () => {
  afterEach(() => act(() => hideContextMenu()));

  it.each([true, false])('covers the frame and toasts through promotion (verified %s)', async verified => {
    await mount();
    const draft = container.querySelector<HTMLTextAreaElement>('textarea.composer-input')!;
    const frame = draft.closest('.app-window-frame')!;
    const toasts = container.querySelector('.toast-stack')!;
    const covered = (value: boolean) => {
      expect(frame.hasAttribute('inert')).toBe(value);
      expect(toasts.hasAttribute('inert')).toBe(value);
    };
    const prevented = (target: HTMLElement, modifier: KeyboardEventInit) => {
      const event = new KeyboardEvent('keydown', { key: 'v', bubbles: true, cancelable: true, ...modifier });
      target.dispatchEvent(event);
      return event.defaultPrevented;
    };
    covered(false);
    await act(async () => draft.focus());
    await request(verified ? first : { ...first, session_id: 'unverified' });
    covered(true);
    const field = input();
    expect(field.disabled).toBe(!verified);
    expect(document.activeElement).toBe(verified ? field : button('skip'));
    for (const mod of [{ ctrlKey: true }, { metaKey: true }]) {
      expect(prevented(field, mod)).toBe(!verified);
      expect(prevented(button('skip'), mod)).toBe(true);
    }
    await request(second);
    await resolve(receipt(first, 'cancelled'));
    covered(true);
    expect(input()).not.toBe(field);
    expect(field.value).toBe('');
    expect(document.activeElement).toBe(input());
    expect(prevented(input(), { ctrlKey: true })).toBe(false);
    expect(input().value).toBe('');
    await resolve(receipt(second, 'cancelled'));
    covered(false);
    expect(document.activeElement).toBe(draft);
    expect(save).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
    expect(stop).not.toHaveBeenCalled();
  });

  async function open(field: HTMLInputElement, pointer = false) {
    await act(async () => {
      field.focus();
      const options = { bubbles: true, cancelable: true };
      field.dispatchEvent(pointer
        ? new MouseEvent('contextmenu', { ...options, button: 2 })
        : new KeyboardEvent('keydown', { ...options, key: 'F10', shiftKey: true }));
    });
    const menu = getContextMenuRequest()!;
    expect(menu.anchor).toBe(field);
    expect(menu.sections.flatMap(section => section.items.map(item => item.id))).toEqual(['paste', 'select-all']);
    expect(document.activeElement?.closest('#edit-context-menu')).not.toBeNull();
    return menu;
  }

  it.each([false, true])('retires the exact portal and restores the original draft across promotion (%s)', async queued => {
    await mount();
    const draft = container.querySelector<HTMLTextAreaElement>('textarea.composer-input')!;
    await act(async () => draft.focus());
    await request();
    const old = input();
    const menu = await open(old, queued);
    await request({ ...first });
    if (queued) await request(second);
    expect(getContextMenuRequest()?.id).toBe(menu.id);
    expect(input()).toBe(old);
    await resolve(receipt(first, 'cancelled'));
    expect(old.isConnected).toBe(false);
    expect(old.value).toBe('');
    expect(getContextMenuRequest()).toBeNull();
    expect(document.getElementById('edit-context-menu')).toBeNull();
    if (queued) {
      expect(current()).toBe(second.id);
      expect(document.activeElement).toBe(input());
      expect(input().value).toBe('');
      await resolve(receipt(second, 'cancelled'));
    }
    expect(document.activeElement).toBe(draft);
    expect(save).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
    expect(stop).not.toHaveBeenCalled();
  });

  it.each([false, true])('lets the open edit portal handle Tab (reverse %s)', async shiftKey => {
    await mount();
    await request();
    const field = input();
    await open(field);
    await act(async () => {
      document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', {
        key: 'Tab', shiftKey, bubbles: true, cancelable: true,
      }));
    });
    expect(getContextMenuRequest()).toBeNull();
    expect(document.activeElement).toBe(field);
    expect(field.value).toBe('');
    expect(save).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
    expect(stop).not.toHaveBeenCalled();
  });

  it('leaves a newer edit portal and its keyboard focus alone', async () => {
    await mount();
    await request();
    await open(input());
    const other = document.createElement('input');
    other.type = 'password';
    document.body.append(other);
    try {
      const current = await open(other);
      const focus = document.activeElement;
      await resolve(receipt(first, 'cancelled'));
      expect(getContextMenuRequest()?.id).toBe(current.id);
      expect(getContextMenuRequest()?.anchor).toBe(other);
      expect(document.activeElement).toBe(focus);
    } finally {
      other.remove();
    }
  });
});

describe('Secret request identity and write-only handling', () => {
  it('never transfers an old masked input across a same-tick resolution and promotion', async () => {
    await mount();
    await request();
    await type();
    const stale = input();
    await request(second);
    expect(input()).toBe(stale);
    expect(stale.value).toBe(marker);
    expect(container.innerHTML).not.toContain(marker);
    const saveButton = button('save');
    const skipButton = button('skip');
    const cancel = button('cancel');
    await act(async () => {
      bridge.listeners.get('secret-resolved')!({ payload: receipt(first, 'cancelled') });
      saveButton.click();
      skipButton.click();
      cancel.click();
      key('Enter', { ctrlKey: true });
    });
    expect(current()).toBe(second.id);
    expect(input()).not.toBe(stale);
    expect(input().value).toBe('');
    expect(stale.value).toBe('');
    expect(save).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
    expect(stop).not.toHaveBeenCalled();
  });

  it('clears the actual input even when a new request arrives in the same batch that retired its predecessor', async () => {
    await mount();
    await request();
    await type();
    await click('reveal');
    expect(input().type).toBe('text');
    const stale = input();
    await act(async () => {
      bridge.listeners.get('secret-resolved')!({ payload: receipt(first, 'skipped') });
      bridge.listeners.get('secret-requested')!({ payload: second });
    });
    expect(input()).not.toBe(stale);
    expect(stale.value).toBe('');
    expect(input().value).toBe('');
    expect(input().type).toBe('password');
  });

  it('uses the selected scope once and checks the original id, name, action and selected scope', async () => {
    await mount();
    await request();
    await request(second);
    await type();
    const result = delayed();
    save.mockReturnValueOnce(result.promise);
    await act(async () => {
      container.querySelector<HTMLInputElement>('.secret-prompt-scope input[value=global]')!.click();
      key('Enter', { metaKey: true });
      key('Enter', { ctrlKey: true });
      key('Escape');
      key('c', { ctrlKey: true });
      button('save').click();
      button('skip').click();
    });
    expect(save.mock.calls).toEqual([[{ secretRequestId: first.id, value: marker, scope: 'global' }]]);
    expect(skip).not.toHaveBeenCalled();
    expect(stop).not.toHaveBeenCalled();
    for (const wrong of [receipt(first), { ...receipt(first), name: second.name }, receipt(first, 'skipped')]) {
      await resolve(wrong);
      expect(current()).toBe(first.id);
    }
    pending.mockResolvedValueOnce([first, second]);
    await act(async () => { result.resolve(receipt(second)); });
    expect(current()).toBe(first.id);
    expect(button('save').disabled).toBe(false);
    expect(button('error').textContent).toContain('still open');
    expect(input().value).toBe('');
    await click('save');
    expect(save).toHaveBeenCalledTimes(1);
    await type('fresh simulated input');
    save.mockResolvedValueOnce(receipt(first, 'set', 'global'));
    await click('save');
    expect(current()).toBe(second.id);
    expect(input().value).toBe('');
    expect(button('error')).toBeNull();
  });

  it('keeps masked input intact across identical duplicates and a late bootstrap without replaying a retired request', async () => {
    const initial = delayed();
    pending.mockReturnValueOnce(initial.promise);
    await mount();
    await request();
    await type();
    const initialInput = input();
    await request({ ...first });
    expect(input()).toBe(initialInput);
    expect(input().value).toBe(marker);
    await resolve(receipt(first, 'cancelled'));
    await request(second);
    await type();
    await act(async () => { initial.resolve([first]); });
    await request(first);
    expect(current()).toBe(second.id);
    expect(input().value).toBe(marker);
    expect(save).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
  });

  it('discards conflicting input and unlocks an empty field only after positive original metadata', async () => {
    await mount();
    await request();
    await type();
    const old = input();
    const collision = { ...first, session_id: second.session_id, scope: second.scope };
    await request(collision);
    expect(old.value).toBe('');
    expect(input().value).toBe('');
    expect(input().disabled).toBe(true);
    expect(document.activeElement).toBe(button('check'));
    pending.mockResolvedValueOnce([collision]);
    await click('check');
    expect(button('save').disabled).toBe(true);
    pending.mockResolvedValueOnce([first]);
    await click('check');
    expect(button('save').disabled).toBe(false);
    expect(input().value).toBe('');
    expect(save).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
  });

  it('retires an in-flight conflict check before the next review and rejects a stale answer', async () => {
    const late = delayed();
    pending.mockReturnValueOnce(late.promise);
    // Bootstrap is independent of the live conflict check.
    await mount();
    await request();
    await request({ ...first, reason: 'Different public request' });
    const checking = delayed();
    pending.mockReturnValueOnce(checking.promise);
    await click('check');
    expect(button('check').disabled).toBe(true);
    await request(second);
    await resolve(receipt(first, 'cancelled'));
    await request({ ...second, call_id: 'changed' });
    pending.mockResolvedValueOnce([second]);
    await click('check');
    expect(input().disabled).toBe(false);
    await type();
    await act(async () => {
      late.resolve([first]);
      checking.resolve([]);
    });
    expect(current()).toBe(second.id);
    expect(input().value).toBe(marker);
    expect(save).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
  });

  it('sanitizes a rejected stop and never revives the discarded field', async () => {
    await mount();
    await request();
    await type();
    stop.mockRejectedValueOnce(new Error('raw stop failure ' + marker));
    await click('cancel');
    expect(stop).toHaveBeenCalledWith({ sessionId: visible.id });
    expect(container.textContent).not.toContain('raw stop failure');
    expect(current()).toBe(first.id);
    expect(input().value).toBe('');
    expect(input().disabled).toBe(false);
    expect(save).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
  });

  it('binds Cancel turn to the background worker root and refuses unknown owners', async () => {
    await mount();
    await request(second);
    expect(button('owner').textContent).toContain('Background chat');
    expect(button('owner').textContent).toContain(background.id.slice(0, 8));
    await type();
    await act(async () => key('c', { ctrlKey: true }));
    expect(stop.mock.calls).toEqual([[{ sessionId: background.id }]]);
    expect(input().value).toBe('');
    expect(button('cancel').disabled).toBe(true);
    expect(input().disabled).toBe(true);
    expect(button('save').disabled).toBe(true);
    expect(button('skip').disabled).toBe(true);
    await resolve(receipt(second, 'cancelled'));
    await request({ ...first, session_id: 'unverified' });
    expect(input().disabled).toBe(true);
    expect(button('cancel').disabled).toBe(true);
    expect(button('save').disabled).toBe(true);
    await act(async () => {
      key('c', { ctrlKey: true });
      key('Enter', { ctrlKey: true });
    });
    expect(stop).toHaveBeenCalledTimes(1);
    expect(save).not.toHaveBeenCalled();
    await click('skip');
    expect(skip).toHaveBeenCalledWith({ secretRequestId: first.id });
  });

  it.each(['registered', 'parent completion', 'refused', 'retired'])('keeps private cancellation on the independent worker (%s)', async kind => {
    const invoke = bridge.invoke.getMockImplementation()!;
    const active = snapshot({
      session: visible, sessions: [visible, background, child], busy: true,
      running_session_id: visible.id, running_session_ids: [visible.id, child.id],
      messages: [userMessage(MESSAGE_ID, 'Demo', NOW, visible.id)],
    });
    bridge.invoke.mockImplementation(async (name, args) => name === 'bootstrap' ? active : invoke(name, args));
    pending.mockResolvedValue([second]);
    await mount();
    await type();
    expect(button('cancel').disabled).toBe(false);
    if (kind === 'parent completion') {
      await emit('agent-event', { type: 'turn_finished', session_id: background.id, reason: 'completed', steps: 1 });
      expect(current()).toBe(second.id);
      expect(input().value).toBe(marker);
    }
    if (kind === 'refused') stop.mockRejectedValueOnce(new Error('private failure'));
    if (kind === 'retired') {
      const old = button('cancel');
      await act(async () => {
        bridge.listeners.get('secret-resolved')!({ payload: receipt(second, 'cancelled') });
        old.click();
        key('c', { ctrlKey: true });
      });
      expect(stop).not.toHaveBeenCalled();
    } else {
      await act(async () => {
        key('c', { ctrlKey: true, repeat: true });
        expect(stop).not.toHaveBeenCalled();
        key('c', { ctrlKey: true });
        button('cancel').click();
      });
      expect(stop.mock.calls).toEqual([[{ sessionId: child.id }]]);
      expect(input().value).toBe('');
      expect(button('cancel').disabled).toBe(kind !== 'refused');
    }
    expect(skip).not.toHaveBeenCalled();
    expect(save).not.toHaveBeenCalled();
  });

  it('lets the active permission or private input keep focus until it closes, including held and IME keys', async () => {
    const approval = { target: 'example', action: 'edit', id: 'approve', session_id: visible.id };
    const permit = (id: string) => emit('agent-event', {
      type: 'permission_requested', request: { ...approval, id },
    });
    await mount();
    await permit('one');
    await request();
    expect(current()).toBeUndefined();
    expect(container.querySelector('.permission-dialog')?.contains(document.activeElement)).toBe(true);
    await emit('agent-event', { type: 'permission_resolved', request_id: 'one', decision: 'deny' });
    expect(current()).toBe(first.id);
    await type();
    await permit('two');
    expect(input().value).toBe(marker);
    expect(document.activeElement).toBe(input());
    expect(container.querySelector('.permission-dialog')).toBeNull();
    await act(async () => {
      key('y');
      for (const modifier of [{ repeat: true }, { isComposing: true }, { keyCode: 229 }]) {
        key('Enter', { ...modifier, ctrlKey: true });
        key('c', { ...modifier, ctrlKey: true });
        key('Escape', modifier);
      }
    });
    expect(permission).not.toHaveBeenCalled();
    expect(save).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
    expect(stop).not.toHaveBeenCalled();
    await click('skip');
    expect(current()).toBeUndefined();
    expect(container.querySelector('.permission-dialog')?.contains(document.activeElement)).toBe(true);
  });
});

describe('Secret receipt recovery', () => {
  it('waits after a quiet write, checks only metadata and never posts the value again', async () => {
    const result = delayed();
    save.mockReturnValueOnce(result.promise);
    await mount();
    await request();
    await request(second);
    await type();
    await click('reveal');
    await click('save');
    expect(input().type).toBe('password');
    await elapsed(29_999);
    expect(input().form?.hasAttribute('data-recovering')).toBe(false);
    expect(pending).toHaveBeenCalledTimes(1);
    pending.mockResolvedValueOnce([first, second]);
    await elapsed(1);
    expect(input().value).toBe('');
    expect(input().disabled).toBe(true);
    expect(button('recovery').textContent).toContain('earlier reply');
    expect(input().form?.hasAttribute('data-recovering')).toBe(true);
    expect(document.activeElement).toBe(button('check'));
    await act(async () => {
      key('Escape');
      key('Enter', { metaKey: true });
      button('cancel').click();
    });
    pending.mockResolvedValueOnce([second]);
    await click('check');
    expect(current()).toBe(second.id);
    expect(input().form?.hasAttribute('data-recovering')).toBe(false);
    await type('new simulated input');
    await act(async () => { result.resolve(receipt(second)); });
    expect(current()).toBe(second.id);
    expect(input().value).toBe('new simulated input');
    expect(save).toHaveBeenCalledTimes(1);
    expect(skip).not.toHaveBeenCalled();
    expect(stop).not.toHaveBeenCalled();
  });

  it('does not reveal raw host exceptions, auto-resubmit a failed write or trust an ambiguous queue', async () => {
    await mount();
    await request();
    await type();
    save.mockRejectedValueOnce(new Error('private host detail ' + marker));
    pending.mockResolvedValueOnce([first, first]);
    await click('save');
    expect(input().value).toBe('');
    expect(button('save').disabled).toBe(true);
    expect(container.textContent).not.toContain('private host detail');
    pending.mockRejectedValueOnce(new Error('private host detail'));
    await click('check');
    expect(container.textContent).not.toContain('private host detail');
    await elapsed(60_000);
    expect(pending).toHaveBeenCalledTimes(3);
    pending.mockResolvedValueOnce([first]);
    await click('check');
    expect(input().disabled).toBe(false);
    expect(input().value).toBe('');
    expect(save).toHaveBeenCalledTimes(1);
    await click('save');
    expect(save).toHaveBeenCalledTimes(1);
  });

  it('holds a lost skip across a different root finishing and ignores a timed-out read after a fresh one', async () => {
    const missing = delayed();
    const slowRead = delayed();
    skip.mockReturnValueOnce(missing.promise);
    await mount();
    await request();
    await request(second);
    await type();
    await click('skip');
    expect(input().value).toBe('');
    await emit('agent-event', { type: 'turn_finished', session_id: background.id, reason: 'completed', steps: 1 });
    expect(button('skip').disabled).toBe(true);
    pending.mockReturnValueOnce(slowRead.promise);
    await elapsed(30_000);
    expect(button('check').disabled).toBe(true);
    await elapsed(5_000);
    expect(button('check').disabled).toBe(false);
    pending.mockResolvedValueOnce([first]);
    await click('check');
    await act(async () => { slowRead.resolve([]); });
    expect(current()).toBe(first.id);
    expect(button('skip').disabled).toBe(true);
    await act(async () => { missing.resolve(receipt(first, 'skipped')); });
    expect(current()).toBeUndefined();
    expect(skip).toHaveBeenCalledTimes(1);
    expect(save).not.toHaveBeenCalled();
  });
});
