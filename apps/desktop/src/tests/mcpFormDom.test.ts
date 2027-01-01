// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import type { PendingQuestion } from '../contract';
import { CHILD_SESSION_ID, MESSAGE_ID, NOW, SESSION_ID_2, session, snapshot, userMessage } from './fixtures';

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

const primary = session({ title: 'Original' });
const other = session({ title: 'Another', id: SESSION_ID_2 });
const child = session({ title: 'Worker', id: CHILD_SESSION_ID, parent_id: primary.id });
const sessions = [primary, other, child];
const board = (active = primary) => snapshot({
  session: active, sessions, running_session_id: active.id, running_session_ids: [primary.id, other.id],
  busy: true, steer_turn_id: active === primary ? MESSAGE_ID : SESSION_ID_2,
  messages: [userMessage(MESSAGE_ID, 'Review', NOW, active.id)],
});
const prompt = 'UNTRUSTED <img src="remote"> [help](#link)';
const decision = {
  header: 'Send?', question: prompt + '\n\nSend your agreement to Test  server?', multiple: false, custom: false,
  options: [{ label: 'Decline' }, { label: 'Send to Test  server' }],
};
const agreement: PendingQuestion = {
  id: 'question', session_id: primary.id, call_id: 'call', created_at: NOW, questions: [decision],
  mcp: { server: 'Test  server', tool: 'locations.find', transport: 'streamable_http' },
};
const form: PendingQuestion = {
  ...agreement,
  questions: [
    { header: 'area', question: prompt + '\nArea', multiple: false, custom: true, options: [] },
    { ...decision, question: 'Share the reviewed answers with Test  server?' },
  ],
};
const answer = vi.fn();
const skip = vi.fn();
const pending = vi.fn();
const scroll = Object.getOwnPropertyDescriptor(Element.prototype, 'scrollIntoView');
let root: Root;
let container: HTMLElement;

const get = (selector: string) => container.querySelector<HTMLButtonElement>(selector)!;
const click = (selector: string) => act(async () => get(selector).click());
const emit = (payload: unknown, channel = 'agent-event') => act(async () => {
  host.listeners.get(channel)!({ payload });
});
const ask = (item: PendingQuestion = form) => emit(item, 'question-asked');
const choose = () => click('.question-dock input[value="1"]');
const advance = () => click('.question-next');
const submit = () => click('.question-submit');
const input = () => container.querySelector<HTMLTextAreaElement>('.question-other-input')!;
const type = (value: string) => act(async () => {
  const text = input();
  text.focus();
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set?.call(text, value);
  text.dispatchEvent(new Event('input', { bubbles: true }));
});
async function review() {
  await ask();
  await type('  North  ');
  await advance();
  await choose();
  await advance();
  expect(get('.question-submit').disabled).toBe(false);
  expect(get('.question-review').textContent).toContain('North');
  expect(answer).not.toHaveBeenCalled();
}

beforeEach(async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Object.defineProperty(Element.prototype, 'scrollIntoView', { value: vi.fn(), configurable: true });
  localStorage.clear();
  pending.mockReset().mockResolvedValue([]);
  answer.mockReset().mockResolvedValue({ id: form.id, status: 'answered' });
  skip.mockReset().mockResolvedValue({ id: form.id, status: 'skipped' });
  host.invoke.mockReset().mockImplementation(async (name: string, args: { sessionId?: string }) => {
    switch (name) {
      case 'bootstrap': return board();
      case 'open_session_anywhere': case 'load_session': return board(sessions.find(item => item.id === args.sessionId));
      case 'get_home_overview': return { workspace_path: '/work/demo', sessions: [], projects: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'list_empty_sessions': case 'pending_secret_requests': return [];
      case 'answer_question': return answer(args);
      case 'skip_question': return skip(args);
      case 'pending_questions': return pending();
      default: throw new Error('Unexpected IPC');
    }
  });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root.render(createElement(App)));
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  if (scroll) Object.defineProperty(Element.prototype, 'scrollIntoView', scroll);
  else Reflect.deleteProperty(Element.prototype, 'scrollIntoView');
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  expect(JSON.stringify(localStorage)).not.toMatch(/North|UNTRUSTED|locations\.find/);
  expect(host.invoke.mock.calls.some(([name]) => ['cancel_turn', 'stop_session_turn', 'send_prompt'].includes(name))).toBe(false);
  localStorage.clear();
});

describe('MCP form and composer visibility', () => {
  function layout() {
    const holder = get('.composer-dock');
    const field = container.querySelector<HTMLTextAreaElement>('textarea.composer-input')!;
    const transcript = get('.workbench-scroll');
    const view = { height: 450, inputHeight: 42, resized: () => {}, inputResized: () => {} };
    vi.stubGlobal('ResizeObserver', class {
      constructor(private callback: () => void) {}
      observe(node: HTMLElement) {
        if (node === holder) view.resized = this.callback;
        if (node === field) view.inputResized = this.callback;
      }
      unobserve() {}
      disconnect() {}
    });
    vi.spyOn(holder, 'offsetWidth', 'get').mockReturnValue(500);
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
      if (this === holder) return new DOMRect(0, 140, 600, view.height);
      const top = 140 - holder.scrollTop * 1.2;
      if (this === field) return new DOMRect(2, top + 476, 580, view.inputHeight);
      if (this.matches('.question-dock')) return new DOMRect(2, top + 10, 580, 430);
      if (this.matches('.mcp-form-source')) return new DOMRect(6, top + 44, 540, 60);
      if (this.matches('.question-step')) return new DOMRect(6, top + 140, 36, 30);
      return new DOMRect();
    });
    transcript.scrollTop = 122;
    return { holder, field, transcript, view };
  }

  it('keeps an active draft visible, then restores the trusted source when focus returns to the form', async () => {
    const { holder, field, transcript } = layout();
    await act(async () => {
      field.focus();
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, 'An unrelated draft');
      field.dispatchEvent(new Event('input', { bubbles: true }));
      field.setSelectionRange(3, 8, 'backward');
    });
    await ask();
    expect(document.activeElement).toBe(field);
    expect(field.getBoundingClientRect().bottom).toBeLessThanOrEqual(590);
    const pane = get('.question-panes');
    pane.scrollTop = 83;
    holder.scrollTop = 120;
    const tab = get('.question-step');
    await act(async () => tab.focus());
    expect(document.activeElement).toBe(tab);
    expect(get('.question-dock').getBoundingClientRect().top).toBeGreaterThanOrEqual(140);
    expect(get('.mcp-form-source').getBoundingClientRect().top).toBeGreaterThanOrEqual(140);
    expect(get('.question-dock').getBoundingClientRect().bottom).toBeLessThanOrEqual(590);
    await act(async () => field.focus());
    expect(field.getBoundingClientRect().bottom).toBeLessThanOrEqual(590);
    expect(field.value).toBe('An unrelated draft');
    expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([3, 8, 'backward']);
    expect(pane.scrollTop).toBe(83);
    expect(transcript.scrollTop).toBe(122);
    expect(answer).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
  });

  it('resizes only for the focused owner and retires its measurements after replacement', async () => {
    const { holder, field, view, transcript } = layout();
    view.height = 650;
    await ask();
    await act(async () => field.focus());
    expect(holder.scrollTop).toBe(0);
    view.height = 450;
    await act(async () => view.resized());
    expect(field.getBoundingClientRect().bottom).toBeLessThanOrEqual(590);
    const stale = view.resized;
    await ask({ ...form, mcp: { ...form.mcp!, tool: 'changed' } });
    expect(get('.mcp-form-notice').textContent).toContain('changed');
    holder.scrollTop = 0;
    await act(async () => { field.focus(); stale(); });
    expect(holder.scrollTop).toBe(0);
    expect(transcript.scrollTop).toBe(122);
    expect(answer).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
  });

  it('tracks a growing input and the warning at a height where only part of the form fits', async () => {
    const { holder, field, view } = layout();
    await ask();
    await act(async () => field.focus());
    view.inputHeight = 211;
    await act(async () => view.inputResized());
    expect(field.getBoundingClientRect().bottom).toBeLessThanOrEqual(590);
    expect(field.getBoundingClientRect().top).toBeGreaterThanOrEqual(140);
    view.height = 210;
    holder.scrollTop = 160;
    const tab = get('.question-step');
    await act(async () => tab.focus());
    expect(document.activeElement).toBe(tab);
    expect(get('.mcp-form-source').getBoundingClientRect().top).toBeGreaterThanOrEqual(140);
    expect(tab.getBoundingClientRect().bottom).toBeLessThanOrEqual(350);
    expect(get('.question-dock input:checked')).toBeNull();
    expect(answer).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
  });
});

describe('Question field menu ownership', () => {
  afterEach(() => act(() => hideContextMenu()));

  async function open(field: HTMLTextAreaElement) {
    await act(async () => {
      field.focus();
      field.setSelectionRange(1, 4, 'backward');
      field.dispatchEvent(new KeyboardEvent('keydown', { key: 'F10', shiftKey: true, bubbles: true, cancelable: true }));
    });
    const menu = getContextMenuRequest()!;
    expect(menu.anchor).toBe(field);
    expect(menu.menuId).toBe('edit-context-menu');
    expect(document.getElementById('edit-context-menu')).not.toBeNull();
    return menu;
  }

  it.each(['local', 'MCP', 'conflict'])('closes the retired %s menu but keeps it on exact replay', async (kind) => {
    const { mcp, ...question } = form;
    const request = kind === 'local' ? question : form;
    await ask(request);
    await type('North');
    const field = input();
    const current = await open(field);
    await ask({ ...request });
    expect(getContextMenuRequest()?.id).toBe(current.id);
    expect(input()).toBe(field);
    expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([1, 4, 'backward']);
    if (kind === 'conflict') {
      await ask({ ...form, mcp: { ...mcp!, tool: 'other' } });
      expect(get('.mcp-form-notice').textContent).toContain('changed');
    } else {
      await emit({ id: form.id, status: 'cancelled' }, 'question-resolved');
    }
    expect(field.isConnected).toBe(false);
    expect(getContextMenuRequest()).toBeNull();
    expect(document.getElementById('edit-context-menu')).toBeNull();
    expect(answer).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
  });

  it('does not close a composer menu when the pending question disappears', async () => {
    await ask();
    const field = container.querySelector<HTMLTextAreaElement>('textarea.composer-input')!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, 'Unrelated draft');
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
    const current = await open(field);
    await emit({ id: form.id, status: 'cancelled' }, 'question-resolved');
    expect(getContextMenuRequest()?.id).toBe(current.id);
    expect(getContextMenuRequest()?.anchor).toBe(field);
    expect([field.value, field.selectionStart, field.selectionEnd, field.selectionDirection])
      .toEqual(['Unrelated draft', 1, 4, 'backward']);
  });

  it('ignores a retired Select All even when a replacement has the same value and selection', async () => {
    await ask();
    await type('North');
    const old = input();
    const previous = await open(old);
    const stale = previous.sections.flatMap(section => section.items)
      .find(item => item.id === previous.textActions?.selectAll)!;
    await ask({ ...form, id: 'replacement', call_id: 'another-call' });
    await emit({ id: form.id, status: 'cancelled' }, 'question-resolved');
    expect(getContextMenuRequest()).toBeNull();
    expect(document.activeElement).toBe(get('.mcp-form-source'));
    expect(input()).not.toBe(old);
    expect(input().value).toBe('');
    await type('North');
    const current = await open(input());
    const focus = document.activeElement;
    await act(async () => { await stale.onSelect(); previous.restoreFocus?.(); });
    expect(getContextMenuRequest()?.id).toBe(current.id);
    expect(document.activeElement).toBe(focus);
    expect([input().value, input().selectionStart, input().selectionEnd, input().selectionDirection])
      .toEqual(['North', 1, 4, 'backward']);
    expect(answer).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
  });
});

describe('MCP form disclosure and sharing', () => {
  it('shows authenticated metadata above plain text and requires deliberate review even with no data fields', async () => {
    await ask(agreement);
    const dock = get('[data-mcp-form]');
    expect(dock.textContent).toContain('Streamable HTTP');
    expect(get('.mcp-form-source').textContent).toContain('Never enter secrets.');
    expect(get('.mcp-form-route').textContent).toContain('locations.find');
    expect(get('.mcp-form-route').textContent).toContain('Test  server');
    expect(get('.question-text').textContent).toContain(prompt);
    expect(dock.querySelector('img, a')).toBeNull();
    expect(get('.question-submit')).toBeNull();
    await choose();
    await advance();
    expect(get('.question-review').textContent).toContain(prompt);
    expect(get('.question-submit').getAttribute('aria-label')).toBe('Send agreement');
    await act(async () => {
      get('.question-dock-form').dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
      for (const options of [{ repeat: true }, { ctrlKey: true }, { metaKey: true }, { isComposing: true }]) {
        const event = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true, ...options });
        get('.question-submit').dispatchEvent(event);
        expect(event.defaultPrevented).toBe(true);
      }
      get('.question-submit').dispatchEvent(new MouseEvent('click', { detail: 2, bubbles: true }));
    });
    expect(answer).not.toHaveBeenCalled();
    await submit();
    expect(answer.mock.calls).toEqual([[{ questionId: form.id, answers: [{ selected: [1], custom: null }] }]]);
  });

  it('keeps ordinary model questions ordinary, even with the exact same text', async () => {
    const { mcp, ...question } = agreement;
    await emit({ ...question, questions: [{ ...decision, mcp }] }, 'question-asked');
    expect(get('[data-mcp-form]')).toBeNull();
    expect(get('.mcp-form-source')).toBeNull();
    await choose();
    await submit();
    expect(answer).toHaveBeenCalledTimes(1);
  });

  it.each(['decline', 'skip'])('never sends field data on %s', async (action) => {
    await ask();
    await type('North');
    if (action === 'skip') await click('.question-skip');
    else {
      await advance();
      await click('.question-dock input[value="0"]');
      await advance();
      expect(get('.question-submit').textContent).toEqual('Decline');
      await submit();
    }
    expect(skip.mock.calls).toEqual([[{ questionId: form.id }]]);
    expect(answer).not.toHaveBeenCalled();
    expect(JSON.stringify(host.invoke.mock.calls)).not.toContain('North');
  });

  it('clears a prior sharing choice on edit and recovers a typed validation failure without auto-retrying', async () => {
    await review();
    await click('.question-edit');
    expect(input().value).toBe('  North  ');
    await type('North East');
    await advance();
    expect(get('.question-option input:checked')).toBeNull();
    await choose();
    await advance();
    const problem = 'Check the length of your text against the requested range.';
    answer.mockRejectedValueOnce('invalid answer: ' + problem);
    pending.mockResolvedValue([form]);
    await submit();
    expect(get('.question-dock-error').textContent).toContain(problem);
    expect(get('.question-submit')).toBeNull();
    expect(get('.question-dock input:checked')).toBeNull();
    await click('.question-back');
    expect(input().value).toBe('North East');
    await advance();
    await choose();
    await advance();
    expect(answer).toHaveBeenCalledTimes(1);
    await submit();
    expect(answer.mock.calls[1]).toEqual([{ questionId: form.id, answers: [
      { selected: [], custom: 'North East' }, { selected: [1], custom: null },
    ] }]);
    expect(get('[data-question-dock]')).toBeNull();
  });

  it('keeps optional omission exclusive with other choices in either order', async () => {
    await ask({ ...form, questions: [{
      question: 'Tags', multiple: true, custom: false, options: [
        { label: 'One' }, { label: 'Two' }, { label: 'Leave out', description: 'Do not send this field.' },
      ],
    }, decision] });
    for (const id of [0, 1, 2]) await click('.question-dock input[value="' + id + '"]');
    const selected = () => Array.from(container.querySelectorAll<HTMLInputElement>('.question-dock input:checked'), e => e.value);
    expect(selected()).toEqual(['2']);
    await click('.question-dock input[value="1"]');
    expect(selected()).toEqual(['1']);
  });
});

describe('MCP owner transitions', () => {
  const permit = { id: 'approval', session_id: primary.id, target: 'src/file.ts', action: 'edit' };
  const switchTo = (id: string) => click('.session-row[data-session-id="' + id + '"]');
  const privateSurface = () => {
    expect(container.textContent).not.toMatch(/North|UNTRUSTED|locations\.find/);
    expect(get('.question-other-input')).toBeNull();
    expect(get('.question-submit')).toBeNull();
  };

  it('does not echo prompts in the Home banner, or inherit a previous agreement on return', async () => {
    await ask(agreement);
    await choose();
    await advance();
    const stale = get('.question-submit');
    await click('.sidebar-brand');
    expect(get('.question-banner').textContent).toContain('MCP form');
    privateSurface();
    await click('.question-banner-answer');
    expect(get('.question-dock input:checked')).toBeNull();
    await act(async () => stale.click());
    expect(answer).not.toHaveBeenCalled();
  });

  it('masks the editor behind a permission and preserves fields without the old sharing choice', async () => {
    await review();
    const stale = get('.question-submit');
    await emit({ type: 'permission_requested', request: permit });
    privateSurface();
    await act(async () => stale.click());
    await emit({ type: 'permission_resolved', request_id: permit.id, decision: 'allow' });
    expect(get('.question-dock input:checked')).toBeNull();
    await click('.question-back');
    expect(input().value).toBe('  North  ');
    expect(answer).not.toHaveBeenCalled();
  });

  it('rejects submit, skip and Stop even before React commits a covering permission', async () => {
    await review();
    const share = get('.question-submit');
    const decline = get('.question-skip');
    const stop = get('.question-stop');
    await act(async () => {
      stop.focus();
      host.listeners.get('agent-event')!({ payload: { type: 'permission_requested', request: permit } });
      stop.click();
      stop.dispatchEvent(new KeyboardEvent('keydown', { key: 'g', ctrlKey: true, bubbles: true }));
      host.listeners.get('agent-event')!({ payload: {
        type: 'permission_resolved', request_id: permit.id, decision: 'allow',
      } });
      share.click();
      decline.click();
      stop.click();
      stop.dispatchEvent(new KeyboardEvent('keydown', { key: 'g', ctrlKey: true, bubbles: true }));
    });
    expect(answer).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
    expect(get('.question-dock input:checked')).toBeNull();
  });

  it('unmounts all questions on blur, preserving local fields without restoring consent', async () => {
    await review();
    const old = get('.question-submit');
    await act(async () => { window.dispatchEvent(new Event('blur')); });
    privateSurface();
    await act(async () => { window.dispatchEvent(new Event('focus')); old.click(); });
    expect(answer).not.toHaveBeenCalled();
    expect(get('.question-dock input:checked')).toBeNull();
    await click('.question-back');
    expect(input().value).toBe('  North  ');
  });

  it('exposes Open chat as an explicit native Tab stop without intercepting either direction', async () => {
    await ask({ ...form, session_id: child.id });
    await switchTo(other.id);
    privateSurface();
    const back = get('.mcp-form-notice button');
    expect(back.getAttribute('tabindex')).toBe('0');
    host.invoke.mockClear();
    await act(async () => {
      back.focus();
      expect(document.activeElement).toBe(back);
      for (const shiftKey of [false, true]) {
        const event = new KeyboardEvent('keydown', { key: 'Tab', shiftKey, bubbles: true, cancelable: true });
        back.dispatchEvent(event);
        expect(event.defaultPrevented).toBe(false);
      }
    });
    expect(host.invoke.mock.calls.some(([name]) => ['open_session_anywhere', 'load_session'].includes(name))).toBe(false);
    expect(answer).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
  });

  it('allows the verified active child and never shows its answers on a different chat', async () => {
    await ask({ ...form, session_id: child.id });
    await type('North');
    await advance();
    await choose();
    await advance();
    expect(get('.question-review')).not.toBeNull();
    const stale = get('.question-submit');
    const staleStop = get('.question-stop');
    expect(staleStop).not.toBeNull();
    await switchTo(other.id);
    privateSurface();
    expect(get('.question-stop')).toBeNull();
    await act(async () => {
      staleStop.click();
      const notice = get('.mcp-form-notice button');
      notice.focus();
      notice.dispatchEvent(new KeyboardEvent('keydown', { key: 'g', ctrlKey: true, bubbles: true }));
    });
    await act(async () => stale.click());
    expect(answer).not.toHaveBeenCalled();
    await click('.mcp-form-notice button');
    expect(host.invoke).toHaveBeenCalledWith('open_session_anywhere', {
      sessionId: primary.id, expectedWorkspace: '/work/demo', expectedCreatedAt: primary.created_at,
    });
    expect(get('[data-mcp-form]')).not.toBeNull();
    expect(get('.question-dock input:checked')).toBeNull();
    await click('.question-back');
    expect(input().value).toBe('North');
  });

  it.each(['resolved', 'covered', 'changed'])('rejects the background return before React commits a %s notice', async (change) => {
    await ask({ ...form, session_id: child.id });
    await type('North');
    await switchTo(other.id);
    privateSurface();
    const back = get('.mcp-form-notice button');
    expect(back).not.toBeNull();
    host.invoke.mockClear();
    await act(async () => {
      if (change === 'resolved') {
        host.listeners.get('question-resolved')!({ payload: { id: form.id, status: 'cancelled' } });
      } else if (change === 'covered') {
        host.listeners.get('agent-event')!({ payload: { type: 'permission_requested', request: permit } });
      } else {
        host.listeners.get('question-asked')!({ payload: {
          ...form, session_id: child.id, mcp: { ...form.mcp, tool: 'replacement' },
        } });
      }
      back.click();
    });
    expect(host.invoke.mock.calls.some(([name]) => ['open_session_anywhere', 'load_session'].includes(name))).toBe(false);
    expect(answer).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
    privateSurface();
  });

  it('never prioritizes a hidden MCP draft over a request in the active chat', async () => {
    await review();
    await switchTo(other.id);
    privateSurface();
    const next = { ...agreement, id: 'next', session_id: other.id };
    await ask(next);
    expect(get('[data-mcp-form]').dataset.questionId).toBe('next');
    expect(container.textContent).not.toContain('North');
    await emit({ id: 'next', status: 'cancelled' }, 'question-resolved');
    privateSurface();
    expect(answer).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
  });

  it('waits for the owner, keeps unknown children private, and never sends their answers or declines', async () => {
    await ask({ ...form, session_id: 'unknown' });
    privateSurface();
    expect(get('.mcp-form-notice button')).toBeNull();
    expect(answer).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
  });

  it.each(['missing', 'changed', 'invalid'])('discards the editor on a %s recipient in a repeated envelope', async (change) => {
    await review();
    const stale = get('.question-submit');
    const { mcp, ...ordinary } = form;
    await emit(change === 'missing' ? ordinary :
      { ...form, mcp: change === 'invalid' ? null : { ...mcp, tool: 'different' } }, 'question-asked');
    privateSurface();
    expect(get('.mcp-form-notice').textContent).toContain('changed');
    await act(async () => stale.click());
    await ask();
    privateSurface();
    expect(answer).not.toHaveBeenCalled();
    expect(skip).not.toHaveBeenCalled();
  });

  it('does not let a late success or stale activation touch the next pending form', async () => {
    let resolve!: (value: unknown) => void;
    answer.mockImplementation(() => new Promise(done => { resolve = done; }));
    await review();
    const stale = get('.question-submit');
    await act(async () => { stale.click(); stale.click(); });
    expect(answer).toHaveBeenCalledTimes(1);
    expect(get('.question-stop').disabled).toBe(true);
    await act(async () => {
      const toggle = get('.question-dock header button');
      toggle.focus();
      toggle.dispatchEvent(new KeyboardEvent('keydown', { key: 'g', ctrlKey: true, bubbles: true }));
    });
    await ask({ ...agreement, id: 'new', call_id: 'new' });
    await emit({ id: form.id, status: 'cancelled' }, 'question-resolved');
    await act(async () => { resolve({ id: form.id, status: 'answered' }); stale.click(); });
    expect(get('.question-dock').dataset.questionId).toBe('new');
    expect(get('.question-dock input:checked')).toBeNull();
    expect(answer).toHaveBeenCalledTimes(1);
    expect(skip).not.toHaveBeenCalled();
  });
});
