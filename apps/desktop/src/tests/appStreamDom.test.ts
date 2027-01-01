// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, PendingQuestion, PendingSecretRequest, WorkspaceSnapshot } from '../contract';
import {
  assistantMessage, MESSAGE_ID, MESSAGE_ID_2, NOW, SESSION_ID, SESSION_ID_2, session, snapshot, textPart, userMessage,
} from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(), bootstrap: vi.fn(),
  listeners: new Map<string, (event: { payload: unknown }) => void>(),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: (event: { payload: unknown }) => void) => {
    host.listeners.set(name, receive);
    return () => { if (host.listeners.get(name) === receive) host.listeners.delete(name); };
  },
}));

const scroll = Element.prototype.scrollIntoView;
const prompt = userMessage(MESSAGE_ID, 'Check this', NOW);
const visible = session();
const other = session({ id: SESSION_ID_2 });
const busy = snapshot({
  session: visible, sessions: [visible, other], busy: true, messages: [prompt],
  running_session_id: SESSION_ID, running_session_ids: [SESSION_ID, SESSION_ID_2],
});
const details = { session_id: SESSION_ID, message_id: MESSAGE_ID_2 };
const emit = (payload: AgentEvent) => host.listeners.get('agent-event')!({ payload });
const delta = (text: string) => emit({ type: 'text_delta', ...details, delta: text });
let root: Root;
let hostNode: HTMLDivElement;
let visibility: 'visible' | 'hidden' | undefined;
const switchTo = (next: typeof visibility) => {
  visibility = next;
  document.dispatchEvent(new Event('visibilitychange'));
};
const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const feed = () => hostNode.querySelector('.turn-feed')?.textContent ?? '';

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'requestAnimationFrame', 'cancelAnimationFrame'] });
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  visibility = 'hidden';
  Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => visibility });
  Object.defineProperty(document, 'hidden', {
    configurable: true, get: () => visibility === undefined ? undefined : visibility === 'hidden',
  });
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  host.bootstrap.mockReset().mockResolvedValue(busy);
  host.invoke.mockReset().mockImplementation(async (name: string) => {
    switch (name) {
      case 'bootstrap': return host.bootstrap();
      case 'get_home_overview': return { workspace_path: busy.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions': case 'prune_empty_sessions': case 'list_projects':
      case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native request');
    }
  });
  hostNode = document.createElement('div');
  document.body.append(hostNode);
  root = createRoot(hostNode);
});

afterEach(() => {
  act(() => root.unmount());
  expect(host.listeners.has('agent-event')).toBe(false);
  expect(JSON.stringify(localStorage)).not.toContain('only-live');
  expect(host.invoke.mock.calls.filter(([name]) => [
    'send_prompt', 'cancel_turn', 'reply_permission', 'answer_question', 'answer_secret_request',
  ].includes(name))).toEqual([]);
  hostNode.remove();
  localStorage.clear();
  Reflect.deleteProperty(document, 'visibilityState');
  Reflect.deleteProperty(document, 'hidden');
  Element.prototype.scrollIntoView = scroll;
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

async function mount() {
  await act(async () => root.render(createElement(App)));
  await advance(100);
  expect(host.listeners.has('agent-event')).toBe(true);
}

it('suspends pending frames on hide and immediately restores text and reasoning in order for only this chat', async () => {
  visibility = 'visible';
  await mount();
  act(() => {
    delta('only-live');
    switchTo('hidden');
    emit({ ...details, type: 'reasoning_delta', delta: 'notes' });
    emit({ ...details, type: 'text_delta', session_id: SESSION_ID_2, delta: 'other session' });
    delta('latest');
  });
  await advance(1200);
  expect(feed()).toBe('');
  act(() => switchTo('visible'));
  const blocks = hostNode.querySelectorAll('.turn-feed .md-body p, .turn-feed .reasoning-body, .turn-feed .md-streaming');
  expect(Array.from(blocks, (el) => el.textContent)).toEqual(['only-live', 'notes', 'latest']);
  expect(feed()).not.toContain('other session');
  act(() => delta(' suffix'));
  await advance(60);
  expect(feed()).toContain('latest suffix');
});

it('keeps the normal frame and fallback behavior on hosts without document visibility', async () => {
  visibility = undefined;
  await mount();
  act(() => delta('only-live'));
  await advance(60);
  expect(feed()).toBe('only-live');
});

it.each(['step', 'tool', 'permission', 'question', 'secret'] as const)(
  'flushes the hidden tail before a %s boundary without waiting for a frame', async (boundary) => {
    await mount();
    act(() => delta('only-live'));
    await advance(500);
    expect(feed()).toBe('');
    const request = { id: MESSAGE_ID, session_id: SESSION_ID, call_id: 'call', created_at: NOW };
    await act(async () => {
      switch (boundary) {
        case 'tool':
          emit({ type: 'tool_call_started', ...details, call_id: 'tool', name: 'read', arguments: { path: 'demo.rs' } });
          break;
        case 'step':
          emit({ type: 'step_finished', ...details, step: 1, model_id: visible.model_id, cost_usd: 0,
            usage: { input_tokens: 1, output_tokens: 2, cache_read_tokens: 0, cache_write_tokens: 0 } });
          break;
        case 'permission':
          emit({ type: 'permission_requested', request: { ...request, action: 'read', target: 'demo.rs' } });
          break;
        case 'question': {
          const payload: PendingQuestion = { ...request, questions: [
            { question: 'Which?', options: [{ label: 'One' }, { label: 'Two' }], custom: true, multiple: false },
          ] };
          host.listeners.get('question-asked')!({ payload });
          break;
        }
        case 'secret': {
          const payload: PendingSecretRequest = { ...request, name: 'DEMO_SAMPLE', scope: 'project' };
          host.listeners.get('secret-requested')!({ payload });
          break;
        }
      }
    });
    expect(feed()).toContain('only-live');
    act(() => switchTo('visible'));
    expect(feed().match(/only-live/g)).toHaveLength(1);
  },
);

it.each(['completed', 'cancelled', 'error'] as const)(
  'settles a hidden %s turn with its last delta before resync, ignoring late output', async (reason) => {
    await mount();
    let finish!: (data: WorkspaceSnapshot) => void;
    host.bootstrap.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
    act(() => {
      delta('only-live');
      delta(' last');
      emit({ type: 'turn_finished', session_id: SESSION_ID, steps: 1, reason });
    });
    expect(feed()).toContain('only-live last');
    expect(hostNode.querySelector('.turn.is-streaming')).toBeNull();
    act(() => { delta('late output'); switchTo('visible'); });
    expect(feed()).not.toContain('late output');
    await act(async () => finish(snapshot({
      messages: [prompt, assistantMessage(MESSAGE_ID_2, [textPart('only-live last')], NOW + 1)],
    })));
    expect(feed().match(/only-live last/g)).toHaveLength(1);
  },
);

it('holds an explicit Find jump against a stream flush before the native scroll event', async () => {
  visibility = 'visible';
  host.bootstrap.mockResolvedValue({ ...busy, messages: [userMessage(MESSAGE_ID, 'match then match', NOW)] });
  await mount();
  const scroller = hostNode.querySelector<HTMLElement>('.workbench-scroll')!;
  const move = vi.fn(({ top }: ScrollToOptions) => { scroller.scrollTop = Math.min(2000, top!); });
  Object.defineProperties(scroller, {
    clientHeight: { value: 400 }, scrollHeight: { value: 2400 }, scrollTo: { value: move },
  });
  scroller.getBoundingClientRect = () => new DOMRect(0, 0, 600, 400);
  const original = Object.getOwnPropertyDescriptor(Range.prototype, 'getClientRects');
  Object.defineProperty(Range.prototype, 'getClientRects', {
    configurable: true, value(this: Range) {
      return [new DOMRect(25, (this.startOffset ? 2200 : 120) - scroller.scrollTop, 50, 20)];
    },
  });
  try {
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'f', code: 'KeyF', ctrlKey: true, cancelable: true }));
    });
    const field = hostNode.querySelector<HTMLInputElement>('.session-find-bar .find-input')!;
    scroller.scrollTop = 2000;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, 'match');
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
    const status = () => hostNode.querySelector('[data-find-status]')?.textContent;
    expect(status()).toBe('2 of 2');
    expect(move).not.toHaveBeenCalled();
    expect(hostNode.querySelector('.jump-latest')).toBeNull();

    await act(async () => {
      field.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
    });
    expect(status()).toBe('1 of 2');
    expect(move).toHaveBeenCalledExactlyOnceWith({ top: 0, behavior: 'instant' });
    expect(scroller.scrollTop).toBe(0);
    // The WebView has applied scrollTo but has not dispatched scroll yet.
    act(() => delta('first live words'));
    await advance(70);
    expect(feed()).toContain('first live words');
    expect(scroller.scrollTop).toBe(0);
    expect(document.activeElement).toBe(field);
    const latest = hostNode.querySelector<HTMLButtonElement>('.jump-latest')!;
    expect(latest).not.toBeNull();
    expect(latest.getAttribute('aria-label')).toBe('Jump to the latest message');
    expect(latest.title).toBe('Jump to the latest message');
    expect(latest.querySelector('svg')?.getAttribute('aria-hidden')).toBe('true');
    await act(async () => latest.click());
    expect(scroller.scrollTop).toBe(2000);
    expect(hostNode.querySelector('.jump-latest')).toBeNull();
  } finally {
    if (original) Object.defineProperty(Range.prototype, 'getClientRects', original);
    else Reflect.deleteProperty(Range.prototype, 'getClientRects');
  }
});

it.each(['completed', 'cancelled'] as const)(
  'keeps an attached transcript at the end when a %s tool reflows before the next scroll event', async reason => {
    visibility = 'visible';
    await mount();
    host.bootstrap.mockReturnValueOnce(new Promise(() => {}));
    act(() => {
      delta('partial response');
      emit({ type: 'tool_call_started', ...details, call_id: 'tool', name: 'read', arguments: { path: 'demo.rs' } });
    });
    await advance(50);
    const log = hostNode.querySelector<HTMLElement>('.workbench-scroll')!;
    let top = 2000, size = 2400;
    // WebKit can clamp the offset during the removal of live output. The
    // final status adds 72px back before the resulting scroll is delivered.
    function reflow() {
      if (size === 2400 && !log.querySelector('.turn.is-streaming')) {
        size = 2248;
        top = Math.min(top, 1776);
      }
    }
    Object.defineProperties(log, {
      clientHeight: { value: 400 },
      scrollHeight: { get() { reflow(); return size; } },
      scrollTop: {
        get() { reflow(); return top; },
        set(value: number) { reflow(); top = Math.max(0, Math.min(size - 400, value)); },
      },
    });
    const delivered: number[] = [];
    const observer = new MutationObserver(() => {
      if (log.querySelector('.turn.is-streaming')) return;
      observer.disconnect();
      delivered.push(log.scrollHeight - log.clientHeight - log.scrollTop);
      log.dispatchEvent(new Event('scroll'));
    });
    observer.observe(log, { subtree: true, attributes: true, childList: true });
    try {
      await act(async () => emit({ type: 'turn_finished', session_id: SESSION_ID, steps: 1, reason }));
      await advance(50);
      expect(delivered).toHaveLength(1);
      expect(log.scrollTop).toBe(1848);
      expect(hostNode.querySelector('.jump-latest')).toBeNull();
    } finally {
      observer.disconnect();
    }
  },
);

it('leaves the reader and selected prompt in place while the live reply settles', async () => {
  visibility = 'visible';
  await mount();
  host.bootstrap.mockReturnValueOnce(new Promise(() => {}));
  act(() => delta('partial response'));
  await advance(50);
  const log = hostNode.querySelector<HTMLElement>('.workbench-scroll')!;
  Object.defineProperties(log, { clientHeight: { value: 400 }, scrollHeight: { value: 2400 } });
  log.scrollTop = 625;
  act(() => { log.dispatchEvent(new Event('scroll')); });
  const range = document.createRange();
  range.selectNodeContents(log.querySelector('.turn-bubble-text')!);
  const selection = document.getSelection()!;
  selection.removeAllRanges();
  selection.addRange(range);
  expect(selection.toString()).toBe('Check this');
  await act(async () => {
    delta(' final');
    emit({ type: 'turn_finished', session_id: SESSION_ID, steps: 1, reason: 'completed' });
  });
  await advance(50);
  expect(feed()).toContain('partial response final');
  expect(selection.toString()).toBe('Check this');
  expect(log.scrollTop).toBe(625);
  expect(hostNode.querySelector('.jump-latest')).not.toBeNull();
  selection.removeAllRanges();
});

it('follows the nested layout that replaces live text with final Markdown', async () => {
  visibility = 'visible';
  await mount();
  host.bootstrap.mockReturnValueOnce(new Promise(() => {}));
  act(() => delta('The **answer**'));
  await advance(50);
  const log = hostNode.querySelector<HTMLElement>('.workbench-scroll')!;
  expect(log.querySelector('.md-streaming')).not.toBeNull();
  let top = 2000, size = 2400;
  // The preview is still present in the first layout pass. Removing it
  // clamps the native scroll offset before the new content takes its place.
  function reflow() {
    if (size === 2400 && !log.querySelector('.md-streaming')) {
      size = 2377;
      top = Math.min(top, 1383);
    }
  }
  Object.defineProperties(log, {
    clientHeight: { value: 400 },
    scrollHeight: { get() { reflow(); return size; } },
    scrollTop: {
      get() { reflow(); return top; },
      set(value: number) { reflow(); top = Math.max(0, Math.min(size - 400, value)); },
    },
  });
  await act(async () => emit({ type: 'turn_finished', session_id: SESSION_ID, steps: 1, reason: 'completed' }));
  expect(log.querySelector('.md-streaming')).toBeNull();
  expect(log.querySelector('.md-body strong')?.textContent).toBe('answer');
  act(() => { log.dispatchEvent(new Event('scroll')); });
  expect(log.scrollTop).toBe(1977);
  expect(hostNode.querySelector('.jump-latest')).toBeNull();
});

it.each(['reader', 'small', 'nested', 'expired'] as const)(
  'respects a %s wheel while the tool finishes before native scroll is delivered', async mode => {
    visibility = 'visible';
    await mount();
    let finish!: (data: WorkspaceSnapshot) => void;
    host.bootstrap.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    act(() => {
      delta('partial response');
      emit({ type: 'tool_call_started', ...details, call_id: 'tool', name: 'read', arguments: { path: 'demo.rs' } });
    });
    await advance(50);
    const log = hostNode.querySelector<HTMLElement>('.workbench-scroll')!;
    let top = 2000;
    Object.defineProperties(log, {
      clientHeight: { value: 400 },
      scrollHeight: { value: 2400 },
      scrollTop: { get: () => top, set: (value: number) => { top = Math.max(0, Math.min(2000, value)); } },
      scrollTo: { value: ({ top }: ScrollToOptions) => { log.scrollTop = top!; } },
    });
    const inner = log.querySelector<HTMLElement>('.turn-feed')!;
    if (mode === 'nested') {
      inner.style.overflowY = 'auto';
      inner.scrollTop = 300;
    }
    const movement = mode === 'small' ? 12 : 1380;
    act(() => { inner.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: -movement })); });
    // A nested pane can consume the wheel, or input can stop altogether.
    // A later clamp of the transcript must still follow the final layout.
    if (mode === 'nested') inner.scrollTop = 0;
    if (mode === 'expired') await advance(25);
    top -= movement;
    await act(async () => emit({ type: 'turn_finished', session_id: SESSION_ID, steps: 1, reason: 'cancelled' }));
    act(() => { log.dispatchEvent(new Event('scroll')); });
    await advance(50);
    expect(log.scrollTop).toBe(mode === 'reader' ? 620 : 2000);
    if (mode === 'reader') {
      const latest = hostNode.querySelector<HTMLButtonElement>('.jump-latest')!;
      expect(latest).not.toBeNull();
      expect(latest.title).toBe('Jump to the latest message');
      expect(latest.textContent).toContain('Jump to latest');
      await act(async () => latest.click());
      expect(log.scrollTop).toBe(620); // Navigation stays locked during resync.
      await act(async () => finish(snapshot({
        session: visible, sessions: [visible, other],
        messages: [prompt, assistantMessage(MESSAGE_ID_2, [textPart('partial response')], NOW + 1)],
      })));
      expect(log.scrollTop).toBe(620);
      await act(async () => hostNode.querySelector<HTMLButtonElement>('.jump-latest')!.click());
      expect(log.scrollTop).toBe(2000);
    }
    expect(hostNode.querySelector('.jump-latest')).toBeNull();
  },
);

it('keeps Find in charge of a smooth Jump to latest interrupted before native scrollend', async () => {
  visibility = 'visible';
  host.bootstrap.mockResolvedValue({ ...busy, messages: [userMessage(MESSAGE_ID, 'match match match', NOW)] });
  await mount();
  const log = hostNode.querySelector<HTMLElement>('.workbench-scroll')!;
  const move = vi.fn(({ top, behavior }: ScrollToOptions) => {
    log.scrollTop = behavior === 'smooth' ? 1400 : top!;
  });
  Object.defineProperties(log, {
    clientHeight: { value: 400 }, scrollHeight: { value: 2400 }, scrollTo: { value: move },
  });
  log.getBoundingClientRect = () => new DOMRect(0, 0, 600, 400);
  const original = Object.getOwnPropertyDescriptor(Range.prototype, 'getClientRects');
  Object.defineProperty(Range.prototype, 'getClientRects', {
    configurable: true, value(this: Range) {
      const y = this.startOffset === 0 ? 120 : this.startOffset === 6 ? 600 : 2200;
      return [new DOMRect(25, y - log.scrollTop, 50, 20)];
    },
  });
  try {
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'f', code: 'KeyF', ctrlKey: true, cancelable: true }));
    });
    const field = hostNode.querySelector<HTMLInputElement>('.session-find-bar .find-input')!;
    const next = () => act(async () => {
      field.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
    });
    log.scrollTop = 2000;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, 'match');
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(hostNode.querySelector('[data-find-status]')?.textContent).toBe('3 of 3');
    await next();
    expect(log.scrollTop).toBe(0);
    await act(async () => hostNode.querySelector<HTMLButtonElement>('.jump-latest')!.click());
    expect(move).toHaveBeenLastCalledWith({ top: 2400, behavior: 'smooth' });
    expect(log.scrollTop).toBe(1400);
    await next();
    expect(hostNode.querySelector('[data-find-status]')?.textContent).toBe('2 of 3');
    expect(log.scrollTop).toBe(410);
    log.scrollTop += 614;
    act(() => { log.dispatchEvent(new Event('scroll')); });
    expect(log.scrollTop).toBe(410);
    act(() => delta('live reply'));
    await advance(70);
    expect(feed()).toContain('live reply');
    expect(log.scrollTop).toBe(410);
    expect(document.activeElement).toBe(field);
  } finally {
    if (original) Object.defineProperty(Range.prototype, 'getClientRects', original);
    else Reflect.deleteProperty(Range.prototype, 'getClientRects');
  }
});
