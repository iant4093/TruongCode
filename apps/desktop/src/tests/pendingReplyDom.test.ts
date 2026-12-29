// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { loadAccessModes, saveAccessModes } from '../lib/accessMode';
import { MESSAGE_ID, MESSAGE_ID_2, NOW, SESSION_ID_2, session, snapshot, userMessage } from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(), listeners: new Map<string, (event: { payload: unknown }) => void>(),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, fn: (event: { payload: unknown }) => void) => {
    host.listeners.set(name, fn);
    return () => host.listeners.delete(name);
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const owner = session({ title: 'Original' });
const other = session({ title: 'Another', id: SESSION_ID_2 });
const sessions = [owner, other];
const board = (active = owner) => snapshot({
  session: active, sessions, running_session_id: owner.id, running_session_ids: [owner.id, other.id],
  busy: true, messages: [userMessage(MESSAGE_ID, 'Review', NOW, active.id)],
});
const request = { id: 'permission', session_id: owner.id, target: 'src/file.txt', action: 'edit' };
const question = { id: 'question', session_id: owner.id, call_id: 'call', created_at: NOW,
  questions: [{ question: 'What next?', options: [{ label: 'Start' }], multiple: false, custom: true }] };
const queued = { ...question, id: 'queued', session_id: other.id, call_id: 'queued-call' };
const permission = vi.fn();
const canDenyWithNote = vi.fn();
const denyWithNote = vi.fn();
const answer = vi.fn();
const skip = vi.fn();
const checkPermission = vi.fn();
const pending = vi.fn();
const load = vi.fn();
const scroll = Object.getOwnPropertyDescriptor(Element.prototype, 'scrollIntoView');
let root: Root;
let container: HTMLElement;
const mount = () => act(async () => root.render(createElement(App)));
const get = (selector: string) => container.querySelector<HTMLButtonElement>(selector)!;
const choice = (decision: string) => get('[data-decision="' + decision + '"]');
const check = () => Array.from(container.querySelectorAll('button')).find((button) => button.textContent === 'Check status')!;
const emit = (payload: unknown, channel = 'agent-event') => act(async () => {
  host.listeners.get(channel)!({ payload });
});
const ask = (item = question) => emit(item, 'question-asked');
const permit = (item = request) => emit({ type: 'permission_requested', request: item });
const resolved = (decision = 'allow') => emit({ type: 'permission_resolved', request_id: request.id, decision });
const elapsed = (time: number) => act(async () => { await vi.advanceTimersByTimeAsync(time); });

function delayed<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => { resolve = done; });
  return { promise, resolve };
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Object.defineProperty(Element.prototype, 'scrollIntoView', { value: vi.fn(), configurable: true });
  localStorage.clear();
  pending.mockReset().mockResolvedValue([]);
  permission.mockReset().mockResolvedValue(true);
  canDenyWithNote.mockReset().mockResolvedValue(true);
  denyWithNote.mockReset().mockResolvedValue(true);
  checkPermission.mockReset().mockResolvedValue(true);
  answer.mockReset().mockResolvedValue({ id: question.id, status: 'answered' });
  skip.mockReset().mockResolvedValue({ id: question.id, status: 'skipped' });
  load.mockReset().mockResolvedValue(board(other));
  host.invoke.mockReset().mockImplementation(async (name: string, args: unknown) => {
    switch (name) {
      case 'bootstrap': return board();
      case 'load_session': return load(args);
      case 'get_home_overview': return { workspace_path: '/work/demo', sessions: [], projects: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'list_empty_sessions': case 'pending_secret_requests': return [];
      case 'reply_permission': return permission(args);
      case 'can_deny_permission_with_feedback': return canDenyWithNote(args);
      case 'deny_permission_with_feedback': return denyWithNote(args);
      case 'check_permission_pending': return checkPermission(args);
      case 'answer_question': return answer(args);
      case 'skip_question': return skip(args);
      case 'pending_questions': return pending();
      default: throw new Error('Unexpected IPC');
    }
  });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  if (scroll) Object.defineProperty(Element.prototype, 'scrollIntoView', scroll);
  else Reflect.deleteProperty(Element.prototype, 'scrollIntoView');
  vi.useRealTimers();
  vi.unstubAllGlobals();
  localStorage.clear();
  expect(host.invoke.mock.calls.some(([name]) => ['cancel_turn', 'stop_session_turn', 'send_prompt'].includes(name))).toBe(false);
});

describe('Permission reply recovery', () => {
  it('explains a failed automatic reply on its own open review without retrying or leaking the bridge error', async () => {
    saveAccessModes({ [owner.id]: 'acceptAll' });
    permission.mockRejectedValueOnce(new Error('private-canary'));
    await mount();
    await permit();
    await permit();
    expect(permission).toHaveBeenCalledTimes(1);
    expect(checkPermission.mock.calls).toEqual([[{ requestId: request.id }]]);
    const explanation = get('#permission-desc');
    expect(explanation?.textContent).toContain('Automatic approval failed.');
    expect(get('.permission-dialog')?.getAttribute('aria-describedby')).toContain('permission-desc');
    expect(get('.permission-dialog')?.textContent).not.toContain('private-canary');
    expect(choice('deny').disabled).toBe(false);
    await permit({ ...request, id: 'separate', session_id: other.id });
    await elapsed(6000);
    expect(get('#permission-desc')?.textContent).toContain('Automatic approval failed.');
    expect(permission).toHaveBeenCalledTimes(1);
    await act(async () => choice('deny').click());
    expect(permission).toHaveBeenLastCalledWith({ requestId: request.id, decision: 'deny' });
    expect(get('.permission-dialog')).toBeTruthy();
    expect(get('#permission-desc')?.textContent).not.toContain('Automatic approval failed.');
  });

  it('keeps an uncertain automatic reply locked until the exact open request is confirmed', async () => {
    saveAccessModes({ [owner.id]: 'acceptAll' });
    const receipt = delayed<boolean>();
    permission.mockReturnValueOnce(receipt.promise);
    await mount();
    await permit();
    await elapsed(15_000);
    expect(get('.permission-dialog')).toBeTruthy();
    expect(get('#permission-desc')?.textContent).not.toContain('Automatic approval failed.');
    expect(choice('deny').disabled).toBe(true);
    await act(async () => receipt.resolve(false));
    expect(get('#permission-desc')?.textContent).toContain('Automatic approval failed.');
    expect(choice('deny').disabled).toBe(false);
    await permit();
    expect(permission).toHaveBeenCalledTimes(1);
  });

  it('deduplicates automatic approvals and recovers a refused one into manual review', async () => {
    saveAccessModes({ [owner.id]: 'acceptAll' });
    const receipt = delayed<boolean>();
    permission.mockReturnValueOnce(receipt.promise);
    await mount();
    await permit();
    await permit();
    expect(permission).toHaveBeenCalledTimes(1);
    expect(get('.permission-dialog')).toBeNull();
    await act(async () => { receipt.resolve(false); });
    expect(checkPermission).toHaveBeenCalledWith({ requestId: request.id });
    expect(choice('deny').disabled).toBe(false);
    await permit();
    expect(permission).toHaveBeenCalledTimes(1);
    await act(async () => choice('deny').click());
    expect(permission).toHaveBeenLastCalledWith({ requestId: request.id, decision: 'deny' });
    expect(get('.permission-dialog')).toBeNull();
  });

  it('never submits another automatic or manual approval while the first is uncertain', async () => {
    saveAccessModes({ [owner.id]: 'acceptAll' });
    const receipt = delayed<boolean>();
    permission.mockReturnValueOnce(receipt.promise);
    await mount();
    await permit();
    await elapsed(15_000);
    expect(choice('deny').disabled).toBe(true);
    await permit();
    await act(async () => check().click());
    await act(async () => { receipt.resolve(true); });
    await permit();
    expect(permission).toHaveBeenCalledTimes(1);
    expect(get('.permission-dialog')).toBeNull();
  });

  it('discards automatic recovery when its turn finishes first', async () => {
    saveAccessModes({ [owner.id]: 'acceptAll' });
    const receipt = delayed<boolean>();
    permission.mockReturnValueOnce(receipt.promise);
    await mount();
    await permit();
    await emit({ type: 'turn_finished', session_id: owner.id, reason: 'completed', steps: 1 });
    await act(async () => { receipt.resolve(false); });
    await permit();
    expect(permission).toHaveBeenCalledTimes(1);
    expect(checkPermission).not.toHaveBeenCalled();
    expect(get('.permission-dialog')).toBeNull();
  });

  it('accepts a single same-tick keyboard choice and advances without waiting for the event', async () => {
    await mount();
    await permit();
    await permit({ ...request, id: 'next', target: 'another.rs' });
    await act(async () => {
      for (const key of ['y', 'c', 'n']) window.dispatchEvent(new KeyboardEvent('keydown', { key }));
    });
    expect(permission.mock.calls).toEqual([[{ requestId: request.id, decision: 'allow' }]]);
    expect(get('.permission-target').textContent).toBe('another.rs');
    await resolved();
    await permit();
    await act(async () => choice('deny').click());
    expect(get('.permission-dialog')).toBeNull();
    expect(permission).toHaveBeenCalledTimes(2);
    expect(checkPermission).not.toHaveBeenCalled();
    expect(loadAccessModes()).toEqual({});
  });

  it('handles a refused Always without removing a still-open one-time review', async () => {
    await mount();
    await permit();
    permission.mockResolvedValueOnce(false);
    await act(async () => choice('allow_always').click());
    expect(checkPermission).toHaveBeenCalledWith({ requestId: request.id });
    expect(get('.permission-error').textContent).toContain('one-time');
    expect(choice('allow').disabled).toBe(false);
    expect(permission).toHaveBeenCalledTimes(1);
    await act(async () => choice('allow').click());
    expect(permission).toHaveBeenLastCalledWith({ requestId: request.id, decision: 'allow' });
    expect(get('.permission-dialog')).toBeNull();
  });

  it('only offers a status check while the write or the result remains uncertain', async () => {
    const receipt = delayed<boolean>();
    permission.mockReturnValueOnce(receipt.promise);
    checkPermission.mockRejectedValueOnce(new Error('private fragment'));
    await mount();
    await permit();
    await act(async () => choice('accept-all').click());
    await elapsed(14_999);
    expect(checkPermission).not.toHaveBeenCalled();
    await elapsed(1);
    expect(container.textContent).not.toContain('private fragment');
    expect(get('.permission-awaiting').textContent).toContain('verify delivery');
    await act(async () => check().click());
    expect(get('.permission-awaiting').textContent).toContain('still open');
    expect(choice('deny').disabled).toBe(true);
    await act(async () => window.dispatchEvent(new KeyboardEvent('keydown', { key: 'a' })));
    await act(async () => { receipt.resolve(true); });
    expect(permission).toHaveBeenCalledTimes(1);
    expect(get('.permission-dialog')).toBeNull();
    expect(loadAccessModes()).toEqual({});
  });

  it('recovers an expired permission and never upgrades access on a late receipt', async () => {
    const receipt = delayed<boolean>();
    permission.mockReturnValueOnce(receipt.promise);
    checkPermission.mockResolvedValueOnce(false);
    await mount();
    await permit();
    await act(async () => choice('accept-all').click());
    await elapsed(15_000);
    expect(get('.permission-dialog')).toBeNull();
    await permit({ ...request, id: 'next' });
    await act(async () => { receipt.resolve(true); });
    expect(loadAccessModes()).toEqual({});
    expect(choice('deny').disabled).toBe(false);
  });

  it.each(['allow', 'deny'])('handles an earlier %s event without persisting before a timely receipt', async (decision) => {
    const receipt = delayed<boolean>();
    permission.mockReturnValueOnce(receipt.promise);
    await mount();
    await permit();
    await act(async () => choice('accept-all').click());
    await resolved(decision);
    expect(get('.permission-dialog')).toBeNull();
    expect(loadAccessModes()).toEqual({});
    await act(async () => { receipt.resolve(true); });
    expect(loadAccessModes()).toEqual(decision === 'allow' ? { [owner.id]: 'acceptAll' } : {});
  });

  it('ignores a stale upgrade after another chat replaces the sending view', async () => {
    const change = delayed<ReturnType<typeof board>>();
    const receipt = delayed<boolean>();
    load.mockReturnValueOnce(change.promise);
    permission.mockReturnValueOnce(receipt.promise);
    await mount();
    await act(async () => get('.session-row[data-session-id="' + other.id + '"]').click());
    expect(load).toHaveBeenCalledTimes(1);
    await permit();
    await act(async () => choice('accept-all').click());
    await act(async () => { change.resolve(board(other)); });
    await act(async () => { receipt.resolve(true); });
    expect(permission).toHaveBeenCalledTimes(1);
    expect(loadAccessModes()).toEqual({});
  });

  it('invalidates outstanding grants on unmount', async () => {
    const receipt = delayed<boolean>();
    permission.mockReturnValueOnce(receipt.promise);
    await mount();
    await permit();
    await act(async () => choice('accept-all').click());
    await act(async () => root.render(null));
    await mount();
    await act(async () => { receipt.resolve(true); });
    expect(loadAccessModes()).toEqual({});
    expect(checkPermission).not.toHaveBeenCalled();
  });
});

describe('Optional permission feedback', () => {
  const prompt = { ...request, id: MESSAGE_ID };
  const ids = { requestId: prompt.id, sessionId: prompt.session_id };
  const next = { ...prompt, id: MESSAGE_ID_2, target: 'other.rs' };
  const trigger = () => get('.permission-note-trigger');
  const field = () => container.querySelector<HTMLTextAreaElement>('#permission-note-input')!;
  const send = () => get('.permission-note-actions .button-danger');
  const key = (key: string, options?: KeyboardEventInit) => window.dispatchEvent(
    new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options }),
  );
  const write = (value: string) => act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field(), value);
    field().dispatchEvent(new Event('input', { bubbles: true }));
  });
  const open = async () => {
    await mount();
    await permit(prompt);
    expect(canDenyWithNote.mock.calls).toEqual([[ids]]);
    await act(async () => trigger().click());
    expect(document.activeElement).toBe(field());
    expect(get('#permission-note-hint').textContent).toContain('sent to the assistant and saved in chat history');
  };

  beforeEach(() => vi.stubGlobal('__TAURI_INTERNALS__', {}));

  it('requires positive support for exactly the active head, ignoring stale/queued/unsupported reads', async () => {
    const capability = delayed<boolean>();
    canDenyWithNote.mockReturnValueOnce(capability.promise).mockResolvedValueOnce('true');
    await mount();
    await permit(prompt);
    await permit(next);
    expect(canDenyWithNote.mock.calls).toEqual([[ids]]);
    expect(trigger()).toBeNull();
    await act(async () => { key('Escape'); });
    expect(permission.mock.calls).toEqual([[{ requestId: prompt.id, decision: 'deny' }]]);
    await act(async () => capability.resolve(true));
    expect(get('.permission-target').textContent).toBe(next.target);
    expect(canDenyWithNote.mock.calls).toEqual([[ids], [{ ...ids, requestId: next.id }]]);
    expect(trigger()).toBeNull();
    expect(choice('allow').disabled).toBe(false);
    expect(denyWithNote).not.toHaveBeenCalled();
  });

  it('never probes hidden, inactive or unowned requests', async () => {
    await mount();
    await permit({ ...prompt, session_id: other.id });
    await permit({ ...next, target: '***' });
    await permit({ ...request, session_id: 'unknown' });
    for (let i = 0; i < 3; i++) {
      expect(trigger()).toBeNull();
      await act(async () => choice('deny').click());
    }
    expect(permission).toHaveBeenCalledTimes(3);
    expect(canDenyWithNote).not.toHaveBeenCalled();
  });

  it('keeps automatic approvals silent', async () => {
    saveAccessModes({ [owner.id]: 'acceptAll' });
    await mount();
    await permit(prompt);
    expect(permission.mock.calls).toEqual([[{ requestId: prompt.id, decision: 'allow', automatic: true }]]);
    expect(canDenyWithNote).not.toHaveBeenCalled();
    expect(denyWithNote).not.toHaveBeenCalled();
  });

  it('leaves ordinary choices available if the guarded read fails', async () => {
    canDenyWithNote.mockRejectedValueOnce(new Error('private reason'));
    await mount();
    await permit(prompt);
    expect(trigger()).toBeNull();
    expect(container.textContent).not.toContain('private reason');
    await act(async () => { key('n'); });
    expect(permission.mock.calls).toEqual([[{ requestId: prompt.id, decision: 'deny' }]]);
  });

  it('blocks repeated gestures, shortcuts and composition, and cancels before an ordinary denial', async () => {
    await mount();
    await permit(prompt);
    await act(async () => trigger().dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 2 })));
    expect(field()).toBeNull();
    await act(async () => { trigger().click(); key('y'); });
    expect(choice('allow')).toBeNull();
    await write('y n a c');
    await act(async () => {
      for (const name of ['y', 'n', 'a', 'C', 'Enter']) key(name);
      key('Escape', { repeat: true });
      key('Escape', { isComposing: true });
      key('Escape', { ctrlKey: true });
      field().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
      key('Escape');
      send().click();
      field().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
    });
    expect(document.activeElement).toBe(field());
    await act(async () => { key('Tab', { shiftKey: true }); });
    expect(document.activeElement).toBe(send());
    await act(async () => { key('Tab'); });
    expect(document.activeElement).toBe(field());
    await act(async () => { key('Escape'); });
    expect(document.activeElement).toBe(trigger());
    expect(field()).toBeNull();
    expect(denyWithNote).not.toHaveBeenCalled();
    expect(permission).not.toHaveBeenCalled();
    await act(async () => trigger().click());
    expect(field().value).toBe('');
    await act(async () => get('.permission-note-actions button').click());
    await act(async () => { key('Escape'); });
    expect(permission.mock.calls).toEqual([[{ requestId: prompt.id, decision: 'deny' }]]);
  });

  it('denies one exact request with a trimmed bounded note, without clipping paste or leaking into the queue', async () => {
    await open();
    await permit(next);
    for (const value of [' ', 'a\nb', 'x\u2066y', '💡'.repeat(129), 'a'.repeat(513)]) {
      await write(value);
      expect(send().disabled).toBe(true);
      await act(async () => send().click());
    }
    expect(denyWithNote).not.toHaveBeenCalled();
    const text = 'Review 例 ' + '💡'.repeat(120);
    await write('  ' + text + '  ');
    expect(send().disabled).toBe(false);
    await act(async () => { send().click(); send().click(); key('y'); });
    expect(denyWithNote.mock.calls).toEqual([[{ ...ids, feedback: text }]]);
    expect(permission).not.toHaveBeenCalled();
    expect(get('.permission-target').textContent).toBe(next.target);
    expect(JSON.stringify(localStorage)).not.toContain(text);
    expect(container.textContent).not.toContain(text);
    await act(async () => trigger().click());
    expect(field().value).toBe('');
    expect(loadAccessModes()).toEqual({});
  });

  it('allows an explicit edit and retry after a protected note is refused and still pending', async () => {
    denyWithNote.mockRejectedValueOnce(new Error('private reason'));
    await open();
    await write('unchanged');
    await act(async () => send().click());
    expect(checkPermission.mock.calls).toEqual([[{ requestId: prompt.id }]]);
    expect(get('.permission-error').textContent).toContain('still open');
    expect(container.textContent).not.toContain('private reason');
    expect(field().value).toBe('unchanged');
    expect(document.activeElement).toBe(field());
    await write('retry');
    await act(async () => send().click());
    expect(denyWithNote.mock.calls).toEqual([[{ ...ids, feedback: 'unchanged' }], [{ ...ids, feedback: 'retry' }]]);
    expect(get('.permission-dialog')).toBeNull();
    expect(permission).not.toHaveBeenCalled();
  });

  it('keeps one pending write and checks status without replay while a receipt is late', async () => {
    const result = delayed<boolean>();
    denyWithNote.mockReturnValueOnce(result.promise);
    await open();
    await write('wait');
    await act(async () => send().click());
    await elapsed(15_000);
    expect(send().disabled).toBe(true);
    await act(async () => { check().click(); key('Escape'); key('n'); });
    expect(denyWithNote).toHaveBeenCalledTimes(1);
    expect(checkPermission).toHaveBeenCalledTimes(2);
    await act(async () => result.resolve(true));
    expect(get('.permission-dialog')).toBeNull();
    expect(permission).not.toHaveBeenCalled();
  });

  it('drops a stale positive read after the owning turn finishes', async () => {
    const capability = delayed<boolean>();
    canDenyWithNote.mockReturnValueOnce(capability.promise);
    await mount();
    await permit(prompt);
    await emit({ type: 'turn_finished', session_id: owner.id, reason: 'cancelled', steps: 1 });
    await act(async () => capability.resolve(true));
    expect(trigger()).toBeNull();
    expect(permission).not.toHaveBeenCalled();
    expect(denyWithNote).not.toHaveBeenCalled();
  });

  it('retires a note on hide without granting anything or reviving it when the same window returns', async () => {
    await open();
    await write('temporary');
    const action = send();
    const visibility = vi.spyOn(document, 'hidden', 'get');
    try {
      visibility.mockReturnValue(true);
      await act(async () => { document.dispatchEvent(new Event('visibilitychange')); action.click(); });
      expect(field()).toBeNull();
      visibility.mockReturnValue(false);
      await act(async () => { document.dispatchEvent(new Event('visibilitychange')); key('a'); });
      expect(field()).toBeNull();
      expect(canDenyWithNote.mock.calls).toEqual([[ids], [ids]]);
      await act(async () => get('.permission-note-actions button').click());
      await act(async () => trigger().click());
      expect(field().value).toBe('');
      expect(denyWithNote).not.toHaveBeenCalled();
      expect(permission).not.toHaveBeenCalled();
    } finally {
      visibility.mockRestore();
    }
  });

  it('drops drafts on an interrupted request, preserving the new owner', async () => {
    await open();
    await write('keep out of the next request');
    const action = send();
    await emit({ type: 'permission_resolved', request_id: prompt.id, decision: 'deny' });
    await permit(next);
    await act(async () => action.click());
    expect(field()).toBeNull();
    expect(denyWithNote).not.toHaveBeenCalled();
    await act(async () => trigger().click());
    expect(field().value).toBe('');
  });
});

describe('Question reply recovery', () => {
  it('rejects stale dock handlers before React commits the new head', async () => {
    await mount();
    await ask();
    await ask(queued);
    const staleSkip = get('.question-skip');
    await act(async () => {
      host.listeners.get('question-resolved')!({ payload: { id: question.id, status: 'cancelled' } });
      staleSkip.click();
    });
    expect(skip).not.toHaveBeenCalled();
    expect(get('.question-dock').dataset.questionId).toBe(queued.id);
  });

  it('keeps draft and submit lock when a queued background question finishes', async () => {
    const receipt = delayed<unknown>();
    answer.mockReturnValueOnce(receipt.promise);
    await mount();
    await ask();
    await ask(queued);
    await act(async () => get('.question-option input').click());
    await act(async () => {
      get('.question-submit').click();
      get('.question-skip').click();
    });
    await emit({ type: 'turn_finished', session_id: other.id, reason: 'completed', steps: 1 });
    expect(get('.question-submit').disabled).toBe(true);
    expect(get('.question-skip').disabled).toBe(true);
    expect(answer).toHaveBeenCalledTimes(1);
    expect(skip).not.toHaveBeenCalled();
    await act(async () => { receipt.resolve({ id: question.id, status: 'answered' }); });
    expect(get('.question-dock')).toBeNull();
  });

  it('rejects mismatched receipts and verifies a still-open question before an explicit retry', async () => {
    await mount();
    await ask();
    await ask(queued);
    pending.mockResolvedValue([question, queued]);
    answer.mockResolvedValueOnce({ id: queued.id, status: 'answered' });
    await act(async () => get('.question-option input').click());
    await act(async () => get('.question-submit').click());
    expect(get('.question-dock').dataset.questionId).toBe(question.id);
    expect(get('.question-error').textContent).toContain('still open');
    expect((get('.question-option input') as unknown as HTMLInputElement).checked).toBe(true);
    expect(answer).toHaveBeenCalledTimes(1);
    await act(async () => get('.question-submit').click());
    expect(get('.question-dock').dataset.questionId).toBe(queued.id);
    expect(get('.question-error')).toBeNull();
    expect(answer).toHaveBeenCalledTimes(2);
  });

  it('accepts read-only recovery after a lost skip and fences the late result from the next question', async () => {
    const receipt = delayed<unknown>();
    skip.mockReturnValueOnce(receipt.promise);
    await mount();
    await ask();
    await ask(queued);
    pending.mockResolvedValueOnce([question, { ...question, session_id: 'mismatch' }]);
    await act(async () => get('.question-skip').click());
    await elapsed(29_999);
    expect(pending).toHaveBeenCalledTimes(1);
    await elapsed(1);
    expect(get('.question-skip').disabled).toBe(true);
    pending.mockResolvedValueOnce([queued]);
    await act(async () => check().click());
    expect(get('.question-dock').dataset.questionId).toBe(queued.id);
    await act(async () => { receipt.resolve({ id: queued.id, status: 'skipped' }); });
    expect(get('.question-dock').dataset.questionId).toBe(queued.id);
    expect(skip).toHaveBeenCalledTimes(1);
    expect(get('.question-skip').disabled).toBe(false);
  });

  it('does not leak host errors or enable a retry with mismatched owner metadata', async () => {
    await mount();
    await ask();
    pending.mockResolvedValueOnce([{ ...question, session_id: other.id }]);
    skip.mockRejectedValueOnce(new Error('private fragment'));
    await act(async () => get('.question-skip').click());
    expect(container.textContent).not.toContain('private fragment');
    expect(get('.question-skip').disabled).toBe(true);
    pending.mockResolvedValueOnce([question]);
    await act(async () => check().click());
    expect(get('.question-skip').disabled).toBe(false);
    expect(skip).toHaveBeenCalledTimes(1);
    await act(async () => get('.question-skip').click());
    expect(skip).toHaveBeenCalledTimes(2);
    expect(get('.question-dock')).toBeNull();
  });

  it('does not resurrect a settled question or drop a newer live request on a late bootstrap snapshot', async () => {
    const initial = delayed<unknown>();
    pending.mockReturnValueOnce(initial.promise);
    await mount();
    await ask();
    await emit({ id: question.id, status: 'cancelled' }, 'question-resolved');
    await ask(queued);
    await act(async () => { initial.resolve([question]); });
    await ask();
    expect(get('.question-dock').dataset.questionId).toBe(queued.id);
    await emit({ id: queued.id, status: 'skipped' }, 'question-resolved');
    expect(get('.question-dock')).toBeNull();
    expect(answer).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
  });
});

describe('Question draft lifetime', () => {
  const home = async () => {
    await act(async () => get('.sidebar-brand').click());
    expect(get('.question-dock')).toBeNull();
    expect(get('.question-banner-answer')).not.toBeNull();
  };
  const reopen = () => act(async () => get('.question-banner-answer').click());
  const input = () => container.querySelector<HTMLTextAreaElement>('.question-other-input')!;
  const type = (value: string) => act(async () => {
    const text = input();
    text.focus();
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set?.call(text, value);
    text.dispatchEvent(new Event('input', { bubbles: true }));
  });

  it('recovers the exact answer and review page across Home, without saving text or calling the host with it', async () => {
    await mount();
    const prompts = { ...question, questions: [
      ...question.questions,
      { question: 'Which plan?', multiple: true, custom: true, options: [{ label: 'Second' }] },
    ] };
    await ask(prompts);
    await type('Window-local note');
    await act(async () => get('.question-next').click());
    await act(async () => get('[data-question-index="1"] input').click());
    await act(async () => get('.question-next').click());
    await home();
    await ask(structuredClone(prompts));
    expect(get('.question-dock')).toBeNull();
    await reopen();
    expect(get('.question-review').textContent).toContain('Window-local note');
    expect(get('.question-review').textContent).toContain('Second');
    expect(JSON.stringify(localStorage)).not.toContain('Window-local note');
    expect(JSON.stringify(sessionStorage)).not.toContain('Window-local note');
    expect(JSON.stringify(host.invoke.mock.calls)).not.toContain('Window-local note');
    await act(async () => get('.question-submit').click());
    expect(answer).toHaveBeenCalledWith({
      questionId: prompts.id,
      answers: [{ selected: [], custom: 'Window-local note' }, { selected: [0], custom: null }],
    });
    expect(get('.question-dock')).toBeNull();
    await ask(prompts);
    expect(get('.question-dock')).toBeNull();
    await ask(queued);
    expect(input().value).toBe('');
  });

  it('leaves an active composition in the prompt when a question arrives before the first character', async () => {
    await mount();
    const field = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
    await act(async () => {
      field.focus();
      field.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
    });
    expect(field.value).toBe('');
    expect(field.dataset.composing).toBe('true');
    await ask();
    expect(document.activeElement).toBe(field);
    expect(answer).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
  });

  const switchTo = async (target: typeof owner) => {
    load.mockResolvedValueOnce(board(target));
    await act(async () => get('.session-row[data-session-id="' + target.id + '"]').click());
    expect(load).toHaveBeenLastCalledWith(expect.objectContaining({ sessionId: target.id }));
  };
  const showing = () => get('.question-dock').dataset.questionId;

  it('presents the active session first even when its question arrived last, keeping both drafts separate', async () => {
    await mount();
    await ask(queued);
    await ask();
    expect(showing()).toBe(question.id);
    await type('Original answer');
    await switchTo(other);
    expect(showing()).toBe(queued.id);
    expect(input().value).toBe('');
    await type('Other answer');
    await switchTo(owner);
    expect(showing()).toBe(question.id);
    expect(input().value).toBe('Original answer');
    expect(document.activeElement).toBe(input());
    await act(async () => get('.question-submit').click());
    expect(answer).toHaveBeenCalledExactlyOnceWith({
      questionId: question.id, answers: [{ selected: [], custom: 'Original answer' }],
    });
    expect(showing()).toBe(queued.id);
    expect(input().value).toBe('Other answer');
    expect(get('.question-dock-title').textContent).toContain('another chat');
    expect(skip).not.toHaveBeenCalled();
  });

  it('does not replace an answer being typed when a foreground question arrives', async () => {
    await mount();
    await ask(queued);
    await type('In progress');
    const editing = input();
    await ask();
    expect(input()).toBe(editing);
    expect(document.activeElement).toBe(editing);
    await home();
    await reopen();
    expect(showing()).toBe(question.id);
    await emit({ id: question.id, status: 'cancelled' }, 'question-resolved');
    expect(showing()).toBe(queued.id);
    expect(input().value).toBe('In progress');
    expect(answer).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
  });

  it('restores the same queued form on returning to its chat and fences stale clicks during a load', async () => {
    await mount();
    await ask();
    await type('Saved selection');
    await switchTo(other);
    expect(showing()).toBe(question.id);
    const change = delayed<unknown>();
    load.mockReturnValueOnce(change.promise);
    const stale = get('.question-skip');
    await act(async () => get('.session-row[data-session-id="' + owner.id + '"]').click());
    expect(get('.question-dock').hasAttribute('inert')).toBe(true);
    await act(async () => { stale.click(); get('.question-submit').click(); });
    expect(answer).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
    await act(async () => { change.resolve(board()); });
    expect(showing()).toBe(question.id);
    expect(input().value).toBe('Saved selection');
    expect(document.activeElement).toBe(input());
  });

  it('keeps a pending receipt bound to its own question while the selected session changes', async () => {
    const receipt = delayed<unknown>();
    skip.mockReturnValueOnce(receipt.promise);
    await mount();
    await ask();
    await ask(queued);
    await act(async () => get('.question-skip').click());
    await switchTo(other);
    expect(showing()).toBe(question.id);
    expect(get('.question-skip').disabled).toBe(true);
    expect(get('.question-submit').disabled).toBe(true);
    await act(async () => { receipt.resolve({ id: question.id, status: 'skipped' }); });
    expect(showing()).toBe(queued.id);
    expect(get('.question-skip').disabled).toBe(false);
    expect(skip).toHaveBeenCalledExactlyOnceWith({ questionId: question.id });
    expect(answer).not.toHaveBeenCalled();
  });

  it('restores a background chat answer when an unrelated root finishes', async () => {
    await mount();
    skip.mockResolvedValueOnce({ id: queued.id, status: 'skipped' });
    await ask(queued);
    await type('Only for the background chat');
    await home();
    await emit({ type: 'turn_finished', session_id: owner.id, reason: 'completed', steps: 1 });
    await reopen();
    expect(input().value).toBe('Only for the background chat');
    await act(async () => get('.question-skip').click());
    expect(skip).toHaveBeenCalledWith({ questionId: queued.id });
    expect(answer).not.toHaveBeenCalled();
    expect(input()).toBeNull();
  });

  it('forgets cancelled and skipped requests while away from the workbench', async () => {
    await mount();
    await ask();
    await type('Old draft');
    await home();
    await emit({ id: question.id, status: 'cancelled' }, 'question-resolved');
    expect(get('.question-banner-answer')).toBeNull();
    await ask(queued);
    expect(input().value).toBe('');
    await type('Different reply');
    await home();
    await emit({ id: queued.id, status: 'skipped' }, 'question-resolved');
    await ask({ ...queued, id: 'fresh' });
    expect(input().value).toBe('');
    expect(answer).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
  });

  it('discards answers on a conflicting duplicate and fences the stale button without accepting changed metadata', async () => {
    await mount();
    await ask();
    await type('Private working draft');
    const stale = get('.question-submit');
    await act(async () => {
      host.listeners.get('question-asked')!({ payload: {
        ...question, call_id: 'new-call', session_id: other.id,
        questions: [{ ...question.questions[0], question: 'Changed question' }],
      } });
      stale.click();
    });
    expect(answer).not.toHaveBeenCalled();
    expect(input().value).toBe('');
    expect(get('.question-text').textContent).toBe('What next?');
    expect(container.textContent).not.toContain('Private working draft');
  });

  it('never takes focus or accepts a reply behind a private input or permission prompt', async () => {
    await mount();
    const secret = { id: 'secret-request', session_id: owner.id, call_id: 'private-input',
      name: 'DEMO_VARIABLE', scope: 'project', created_at: NOW };
    await emit(secret, 'secret-requested');
    const privateInput = get('.secret-prompt-form input[type="password"]');
    expect(document.activeElement).toBe(privateInput);
    await ask();
    expect(document.activeElement).toBe(privateInput);
    expect(get('.question-dock').hasAttribute('inert')).toBe(true);
    await act(async () => get('.question-skip').click());
    expect(skip).not.toHaveBeenCalled();
    await emit({ ...secret, status: 'cancelled' }, 'secret-resolved');
    expect(get('.question-dock').hasAttribute('inert')).toBe(false);
    await type('My note');
    await permit();
    expect(get('.permission-dialog').contains(document.activeElement)).toBe(true);
    expect(get('.question-dock').hasAttribute('inert')).toBe(true);
    await act(async () => get('.question-submit').click());
    expect(answer).not.toHaveBeenCalled();
    await resolved();
    expect(input().value).toBe('My note');
    expect(get('.question-dock').hasAttribute('inert')).toBe(false);
  });

  it('restores the disabled form and status action after a quiet timeout away from the workbench', async () => {
    const receipt = delayed<unknown>();
    answer.mockReturnValueOnce(receipt.promise);
    await mount();
    await ask();
    await type('In progress');
    await act(async () => get('.question-submit').click());
    await home();
    expect(get('.question-banner-answer').disabled).toBe(true);
    pending.mockResolvedValueOnce([question]);
    await elapsed(30_000);
    expect(get('.question-banner-answer').disabled).toBe(false);
    expect(get('.question-banner-answer').textContent).toBe('View status');
    await reopen();
    expect(input().value).toBe('In progress');
    expect(input().disabled).toBe(true);
    expect(get('.question-submit').disabled).toBe(true);
    pending.mockResolvedValueOnce([]);
    await act(async () => check().click());
    expect(get('.question-dock')).toBeNull();
    await ask(queued);
    await act(async () => { receipt.resolve({ id: question.id, status: 'answered' }); });
    expect(input().value).toBe('');
    expect(answer).toHaveBeenCalledTimes(1);
    expect(skip).not.toHaveBeenCalled();
  });
});
