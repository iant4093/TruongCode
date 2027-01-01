// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, WorkspaceSnapshot } from '../contract';
import * as recordings from '../lib/recordings';
import { resolveQuoteSelection } from '../lib/messageQuotesDom';
import { enqueuePrompt, loadQueueStore, queueForSession, saveQueueStore } from '../lib/followups';
import { loadPreferences, PREFS_STORAGE_KEY, type UiPreferences } from '../lib/preferences';
import { TRANSCRIPT_PLACES_KEY } from '../lib/transcriptPlaceStore';
import { paletteSettings } from '../lib/settingsSearch';
import {
  SESSION_ID, SESSION_ID_2, CHILD_SESSION_ID, MESSAGE_ID, MESSAGE_ID_2, NOW,
  assistantMessage, model, reasoningPart, session, snapshot, stepMetaPart, textPart, toolCallPart, toolMessage, toolResultPart, userMessage,
} from './fixtures';

const bridge = vi.hoisted(() => ({
  invoke: vi.fn(),
  agent: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: bridge.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof bridge.agent) => {
    if (name === 'agent-event') bridge.agent = receive;
    return () => {};
  },
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const originalScroll = Element.prototype.scrollIntoView;
const lines = (count: number) => Array.from({ length: count }, (_, i) => 'Line ' + (i + 1)).join('\n');
const request = lines(13);
const response = '~~~rust\nlet value = 42;\n~~~';
let root: Root;
let container: HTMLDivElement;
let displayed: WorkspaceSnapshot;
beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal('matchMedia', () => ({
    matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn(),
  }));
  Element.prototype.scrollIntoView = vi.fn();
  bridge.agent = null;
  bridge.invoke.mockReset().mockImplementation(async (name: string) => {
    switch (name) {
      case 'get_session_archives': return {};
      case 'bootstrap': return displayed;
      case 'send_prompt': return new Promise(() => {});
      case 'steer_prompt': return { session_id: SESSION_ID, message_id: 'steering' };
      case 'get_home_overview': return { workspace_path: displayed.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native request ' + name);
    }
  });
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = originalScroll;
  localStorage.clear();
  vi.unstubAllGlobals();
});

async function mount(prefs: Partial<UiPreferences> = {}, { busy = false, worker = false, text = request, reply = response } = {}) {
  const active = worker ? session({ id: CHILD_SESSION_ID, parent_id: SESSION_ID }) : session();
  displayed = snapshot({
    session: active, sessions: worker ? [session(), active] : [active],
    busy, running_session_id: busy ? active.id : null, running_session_ids: busy ? [active.id] : [],
    messages: [
      userMessage('question', text, 1, active.id),
      assistantMessage('answer', [textPart(reply)], 2, active.id),
    ],
  });
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify(prefs));
  await act(async () => root.render(createElement(App)));
}

const get = (selector: string) => container.querySelector<HTMLElement>(selector)!;
const click = (selector: string) => act(async () => get(selector).click());
const key = (key: string, init: KeyboardEventInit, target: EventTarget = window) => act(async () => {
  target.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init }));
});
const type = (selector: string, text: string) => act(async () => {
  const field = get(selector);
  const proto = field instanceof HTMLInputElement ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype;
  Object.getOwnPropertyDescriptor(proto, 'value')!.set!.call(field, text);
  field.dispatchEvent(new Event('input', { bubbles: true }));
});

it('opens Timeline from the switcher and saves its controls without touching the composer draft', async () => {
  await mount({ foldUserMessages: false });
  expect(get('.workbench-shell').dataset.timelineWidth).toBe('comfortable');
  expect(get('.workbench-shell').hasAttribute('data-wrap-code')).toBe(false);
  expect(get('.turn-fold-toggle')).toBeNull();
  for (const term of ['timeline', 'wide', 'wrap code', 'fold user', 'scroll on send', 'find previews', 'remember reading position']) {
    expect(paletteSettings(term)[0]?.tab).toBe('timeline');
  }
  await type('.composer-input', 'Keep me');
  await key('o', { code: 'KeyO', ctrlKey: true });
  await type('.palette-search-input', 'wrap code');
  await click('.palette-setting-row[aria-label="Wrap code blocks"]');
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(get('#settings-tab-timeline').getAttribute('aria-selected')).toBe('true');
  await click('[aria-label="Timeline width"] button:last-child');
  for (const label of ['Wrap code blocks', 'Collapse long messages', 'Scroll to bottom on send', 'Find previews', 'Remember reading position']) {
    await click('[role="switch"][aria-label="' + label + '"]');
  }
  expect(loadPreferences()).toMatchObject({
    timelineWidth: 'wide', wrapCodeBlocks: true, foldUserMessages: true, scrollToBottomOnSubmit: false,
    findPreviews: true, rememberTranscriptPosition: true,
  });
  await click('.settings-back-link');
  expect(get('.workbench-shell').dataset.timelineWidth).toBe('wide');
  expect(get('.workbench-shell').dataset.wrapCode).toBe('true');
  expect(get('.md-code-body code').textContent).toContain('let value = 42;');
  expect(get('.turn-fold-toggle').getAttribute('aria-expanded')).toBe('false');
  expect((get('.composer-input') as HTMLTextAreaElement).value).toBe('Keep me');
});

it('opens high readability from search and preserves the selected width, draft and exact Find hits', async () => {
  await mount({ timelineWidth: 'wide' }, { text: 'A request', reply: 'A **target** and another target.' });
  const selector = '[role="switch"][aria-label="High readability"]';
  const term = 'larger text';
  expect(paletteSettings(term)[0]).toMatchObject({ tab: 'timeline', label: 'High readability' });
  await type('.composer-input', 'My draft');
  for (const enabled of [true, false]) {
    await key('o', { code: 'KeyO', ctrlKey: true });
    await type('.palette-search-input', term);
    await click('.palette-setting-row[aria-label="High readability"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    expect(get('#settings-tab-timeline').getAttribute('aria-selected')).toBe('true');
    expect(get(selector).getAttribute('aria-checked')).toBe(String(!enabled));
    await click(selector);
    expect(get(selector).getAttribute('aria-checked')).toBe(String(enabled));
    await click('.settings-back-link');
    expect(loadPreferences()).toMatchObject({ timelineWidth: 'wide', highReadability: enabled, wrapCodeBlocks: false });
    expect(get('.workbench-shell').hasAttribute('data-high-readability')).toBe(enabled);
    expect(get('.workbench-shell').dataset.timelineWidth).toBe('wide');
    expect((get('.composer-input') as HTMLTextAreaElement).value).toBe('My draft');
    await key('f', { code: 'KeyF', ctrlKey: true });
    await type('.find-input', 'target');
    expect(get('[data-find-status]').textContent).toBe('1 of 2');
    await key('Escape', { code: 'Escape' }, get('.find-input'));
  }
});

it('keeps session previews opt-in and leaves Enter and Shift+Enter navigation intact', async () => {
  await mount({}, { text: 'İX one İX two' });
  await key('f', { code: 'KeyF', ctrlKey: true });
  const input = get('.find-input');
  await type('.find-input', 'İx');
  expect(get('[data-find-status]').textContent).toBe('1 of 2');
  expect(get('.find-preview-trigger')).toBeNull();
  await key('Enter', {}, input);
  expect(get('[data-find-status]').textContent).toBe('2 of 2');
  await key('Enter', { shiftKey: true }, input);
  expect(get('[data-find-status]').textContent).toBe('1 of 2');
  await key('Escape', {}, input);
  expect(get('.find-bar')).toBeNull();
});

it('previews results on hover or by keyboard, commits with Enter and dismisses previews before Find', async () => {
  await mount({ findPreviews: true }, { text: 'needle <img src="x"> another needle' });
  await key('f', { code: 'KeyF', ctrlKey: true });
  const input = get('.find-input');
  await type('.find-input', 'needle');
  expect(get('.find-previews')).toBeNull();
  await act(async () => {
    get('.find-preview-trigger').dispatchEvent(new MouseEvent('mouseover', { bubbles: true }));
  });
  expect(get('.find-previews').textContent).toContain('needle');
  expect(get('.find-previews img')).toBeNull();
  expect(container.querySelectorAll('.find-previews [role=option]')).toHaveLength(2);
  await key('Escape', {}, input);
  expect(get('.find-previews')).toBeNull();
  expect(document.activeElement).toBe(input);
  await key('ArrowDown', {}, input);
  expect(get('[data-find-status]').textContent).toBe('1 of 2');
  expect(input.getAttribute('aria-activedescendant')).toBe(get('.find-previews [aria-posinset="2"]').id);
  await key('Enter', { isComposing: true }, input);
  expect(get('[data-find-status]').textContent).toBe('1 of 2');
  await key('Enter', {}, input);
  expect(get('[data-find-status]').textContent).toBe('2 of 2');
  expect(get('.find-previews')).toBeNull();
  await click('.find-preview-trigger');
  await click('.find-previews [aria-posinset="1"]');
  expect(get('[data-find-status]').textContent).toBe('1 of 2');
  await key('Escape', {}, input);
  expect(get('.find-bar')).toBeNull();
});

it('updates a streaming search and drops its preview before presenting a permission prompt', async () => {
  await mount({ findPreviews: true }, { busy: true, text: 'needle' });
  await key('f', { code: 'KeyF', ctrlKey: true });
  await type('.find-input', 'needle');
  expect(get('[data-find-status]').textContent).toBe('1 of 1');
  await click('.find-preview-trigger');
  const frame = () => new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
  await act(async () => {
    bridge.agent?.({ payload: { type: 'text_delta', session_id: SESSION_ID, message_id: 'answer', delta: 'needle' } });
    await frame();
  });
  await act(frame);
  expect(get('[data-find-status]').textContent).toBe('1 of 2');
  expect(container.querySelectorAll('.find-previews [role=option]')).toHaveLength(2);
  const request = { id: 'test', action: 'read' as const, target: 'workspace.txt', session_id: SESSION_ID };
  await act(async () => bridge.agent?.({ payload: { type: 'permission_requested', request } }));
  expect(get('.find-bar')).toBeNull();
  expect(get('[role=alertdialog] .permission-target')?.textContent).toBe('workspace.txt');
  expect(bridge.invoke.mock.calls.some(([name]) => name === 'cancel_turn')).toBe(false);
});

it('keeps a 12-line prompt visible without a disclosure', async () => {
  await mount({ foldUserMessages: true }, { text: lines(12) });
  expect(get('.turn-fold-toggle')).toBeNull();
  expect(get('.turn-bubble-text').textContent).toBe(lines(12));
});

it('clips a longer prompt visually, preserves quote text and expands while finding hidden lines', async () => {
  await mount({ foldUserMessages: true });
  const body = get('.turn-bubble-text');
  expect(body.classList.contains('is-folded')).toBe(true);
  expect(get('.turn-fold-toggle').getAttribute('aria-controls')).toBe(body.id);
  const range = document.createRange();
  range.selectNodeContents(body);
  const selection = window.getSelection()!;
  selection.removeAllRanges();
  selection.addRange(range);
  expect(resolveQuoteSelection()).toMatchObject({ role: 'user', text: request, messageId: 'question' });
  selection.removeAllRanges();
  await key('f', { code: 'KeyF', ctrlKey: true });
  expect(body.classList.contains('is-folded')).toBe(false);
  await key('Escape', {});
  expect(body.classList.contains('is-folded')).toBe(true);
  await click('.turn-fold-toggle');
  expect(get('.turn-fold-toggle').getAttribute('aria-expanded')).toBe('true');
  expect(body.textContent).toBe(request);
  await click('.turn-fold-toggle');
  expect(body.classList.contains('is-folded')).toBe(true);
});

it('starts Find on screen and refines the chosen offset without undoing manual navigation', async () => {
  await mount({ reduceMotion: 'on' }, { text: 'alpha alphabet alphabet alphabet', reply: 'other words' });
  const scroller = get('.workbench-scroll');
  const scroll = vi.fn(({ top }: { top: number }) => { scroller.scrollTop = top; });
  Object.defineProperties(scroller, {
    clientHeight: { value: 400 }, scrollHeight: { value: 2400 }, scrollTo: { value: scroll },
  });
  scroller.getBoundingClientRect = () => new DOMRect(0, 0, 600, 400);
  const original = Object.getOwnPropertyDescriptor(Range.prototype, 'getClientRects');
  const lines = new Map([[0, 100], [6, 800], [15, 900], [24, 1500]]);
  Object.defineProperty(Range.prototype, 'getClientRects', {
    configurable: true, value(this: Range) {
      return [new DOMRect(25, lines.get(this.startOffset)! - scroller.scrollTop, 50, 14)];
    },
  });
  try {
    await key('f', { code: 'KeyF', ctrlKey: true });
    scroller.scrollTop = 700;
    await type('.find-input', 'alpha');
    expect(get('[data-find-status]').textContent).toBe('2 of 4');
    expect(scroll).not.toHaveBeenCalled();
    expect(scroller.scrollTop).toBe(700);
    await key('Enter', {}, get('.find-input'));
    expect(get('[data-find-status]').textContent).toBe('3 of 4');
    expect(scroller.scrollTop).toBe(707);
    await type('.find-input', 'alphabet');
    expect(get('[data-find-status]').textContent).toBe('2 of 3');
    expect(scroll).toHaveBeenCalledTimes(1);
    scroller.scrollTop = 0;
    await type('.find-input', 'alpha');
    expect(get('[data-find-status]').textContent).toBe('1 of 4');
    expect(scroller.scrollTop).toBe(0);
    scroller.scrollTop = 280;
    await type('.find-input', 'alph');
    expect(get('[data-find-status]').textContent).toBe('2 of 4');
    expect(scroller.scrollTop).toBe(607);
    scroller.scrollTop = 1700;
    await type('.find-input', 'alpha');
    expect(get('[data-find-status]').textContent).toBe('4 of 4');
    expect(scroller.scrollTop).toBe(1307);
    expect(document.activeElement).toBe(get('.find-input'));
    expect(scroll).toHaveBeenCalledTimes(3);
  } finally {
    if (original) Object.defineProperty(Range.prototype, 'getClientRects', original);
    else Reflect.deleteProperty(Range.prototype, 'getClientRects');
  }
});

it('reveals a distant preview immediately in a short transcript without a delayed jump on takeover', async () => {
  await mount({ findPreviews: true, reduceMotion: 'off' }, { text: 'match then match', reply: 'other words' });
  const scroller = get('.workbench-scroll');
  const move = vi.fn(({ top, behavior }: ScrollToOptions) => {
    // A new viewport can ignore an animated scroll while the popup closes.
    if (behavior !== 'smooth') scroller.scrollTop = top!;
  });
  let height = 100;
  Object.defineProperties(scroller, {
    clientHeight: { get: () => height }, scrollHeight: { value: 5539 }, scrollTo: { value: move },
  });
  scroller.getBoundingClientRect = () => new DOMRect(0, 0, 640, height);
  const original = Object.getOwnPropertyDescriptor(Range.prototype, 'getClientRects');
  Object.defineProperty(Range.prototype, 'getClientRects', {
    configurable: true, value(this: Range) {
      return [new DOMRect(25, (this.startOffset ? 5300 : 155) - scroller.scrollTop, 50, 20)];
    },
  });
  try {
    await key('f', { code: 'KeyF', ctrlKey: true });
    scroller.scrollTop = 5278;
    await type('.find-input', 'match');
    const input = get('.find-input');
    expect(get('[data-find-status]').textContent).toBe('2 of 2');
    await key('ArrowUp', {}, input);
    expect(scroller.scrollTop).toBe(5278);
    expect(move).not.toHaveBeenCalled();
    await key('Enter', {}, input);
    expect(get('[data-find-status]').textContent).toBe('1 of 2');
    expect(move).toHaveBeenCalledExactlyOnceWith({ top: 115, behavior: 'instant' });
    expect(scroller.scrollTop).toBe(115);
    const flush = holdFocusFrames();
    height = 140;
    act(() => { window.dispatchEvent(new Event('resize')); });
    flush();
    expect(move).toHaveBeenLastCalledWith({ top: 95, behavior: 'smooth' });
    scroller.scrollTop = 440;
    act(() => { scroller.dispatchEvent(new Event('scroll')); });
    flush();
    expect(scroller.scrollTop).toBe(440);
    await type('.find-input', 'no matches');
    await key('Escape', {}, input);
    scroller.scrollTop = 900;
    flush();
    expect(scroller.scrollTop).toBe(900);
    expect(move).toHaveBeenCalledTimes(2);
  } finally {
    if (original) Object.defineProperty(Range.prototype, 'getClientRects', original);
    else Reflect.deleteProperty(Range.prototype, 'getClientRects');
  }
});

it('respects a manual scroll past a lone hit until Enter or a preview explicitly selects it again', async () => {
  await mount({ findPreviews: true, reduceMotion: 'on' }, { text: 'one needle', reply: 'other words' });
  const scroller = get('.workbench-scroll');
  Object.defineProperties(scroller, {
    clientHeight: { value: 400 }, scrollHeight: { value: 2400 },
  });
  const scroll = vi.fn(({ top }: { top: number }) => { scroller.scrollTop = top; });
  Object.defineProperty(scroller, 'scrollTo', { value: scroll });
  const original = Object.getOwnPropertyDescriptor(Range.prototype, 'getClientRects');
  let measurement = 800;
  Object.defineProperty(Range.prototype, 'getClientRects', {
    configurable: true, value: () => [new DOMRect(25, measurement - scroller.scrollTop, 20, 14)],
  });
  try {
    await key('f', { code: 'KeyF', ctrlKey: true });
    await type('.find-input', 'needle');
    expect(get('[data-find-status]').textContent).toBe('1 of 1');
    expect(scroll).toHaveBeenCalledTimes(1);
    expect(scroller.scrollTop).toBe(607);
    const frames: FrameRequestCallback[] = [];
    vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => frames.push(callback));
    scroller.scrollTop = 1250;
    measurement = 800.65;
    await act(async () => {
      window.dispatchEvent(new Event('resize'));
      for (const frame of frames.splice(0)) frame(performance.now());
    });
    expect(scroll).toHaveBeenCalledTimes(1);
    expect(scroller.scrollTop).toBe(1250);
    await key('Enter', {}, get('.find-input'));
    expect(scroll).toHaveBeenCalledTimes(2);
    expect(scroller.scrollTop).toBeCloseTo(607.65);
    scroller.scrollTop = 1400;
    await click('.find-preview-trigger');
    await click('.find-previews [role="option"]');
    expect(scroll).toHaveBeenCalledTimes(3);
    expect(scroller.scrollTop).toBeCloseTo(607.65);
  } finally {
    if (original) Object.defineProperty(Range.prototype, 'getClientRects', original);
    else Reflect.deleteProperty(Range.prototype, 'getClientRects');
  }
});

it('keeps the same visible reply while opening Find and respects manual scroll on exit', async () => {
  await mount({ foldUserMessages: true });
  const scroller = get('.workbench-scroll');
  const prompt = get('.turn-bubble-text');
  const height = () => prompt.classList.contains('is-folded') ? 250 : 730;
  Object.defineProperties(scroller, {
    clientHeight: { value: 360 }, scrollHeight: { get: () => height() + 800 },
  });
  scroller.getBoundingClientRect = () => new DOMRect(20, 30, 640, 360);
  const row = (y: number, size: number) => new DOMRect(20, 30 + y - scroller.scrollTop, 640, size);
  get('[data-turn-id]').getBoundingClientRect = () => row(0, height() + 800);
  get('.turn-request-row').getBoundingClientRect = () => row(0, height());
  get('.turn-response').getBoundingClientRect = () => row(height(), 800);
  scroller.scrollTop = 280;
  await act(async () => { scroller.dispatchEvent(new Event('scroll')); });
  await key('f', { code: 'KeyF', ctrlKey: true });
  expect(document.activeElement).toBe(get('.find-input'));
  expect(prompt.classList.contains('is-folded')).toBe(false);
  expect(scroller.scrollTop).toBe(760);
  scroller.scrollTop += 90;
  await act(async () => { scroller.dispatchEvent(new Event('scroll')); });
  await key('Escape', {}, get('.find-input'));
  expect(prompt.classList.contains('is-folded')).toBe(true);
  expect(scroller.scrollTop).toBe(370);
});

it('remeasures a naturally wrapped paragraph as the workbench narrows and widens', async () => {
  const observers = new Map<Element, () => void>();
  vi.stubGlobal('ResizeObserver', class {
    constructor(private readonly fn: () => void) {}
    observe(el: Element) { observers.set(el, this.fn); }
    unobserve(el: Element) { observers.delete(el); }
    disconnect() { for (const [el, fn] of observers) if (fn === this.fn) observers.delete(el); }
  });
  await mount({ foldUserMessages: true }, { text: 'A paragraph with no explicit breaks. '.repeat(30) });
  const inner = get('.turn-bubble-text > div');
  inner.style.lineHeight = '20px';
  let height = 260;
  Object.defineProperty(inner, 'offsetHeight', { get: () => height });
  const observe = observers.get(inner)!;
  act(() => observe());
  expect(get('.turn-bubble-text').classList.contains('is-folded')).toBe(true);
  height = 240;
  act(() => observe());
  expect(get('.turn-fold-toggle')).toBeNull();
  expect(inner.isConnected).toBe(true);
});

it('keeps a prompt expanded while a response streams and the user edits their next draft', async () => {
  await mount({ foldUserMessages: true, wrapCodeBlocks: true }, { busy: true });
  await click('.turn-fold-toggle');
  await type('.composer-input', 'Draft in progress');
  await act(async () => {
    bridge.agent?.({ payload: { type: 'text_delta', session_id: SESSION_ID, message_id: 'answer', delta: 'Still writing' } });
    await new Promise<void>((done) => requestAnimationFrame(() => done()));
  });
  expect(get('.md-streaming')?.textContent).toContain('Still writing');
  expect(get('.turn-fold-toggle').getAttribute('aria-expanded')).toBe('true');
  expect((get('.composer-input') as HTMLTextAreaElement).value).toBe('Draft in progress');
});

it('reveals a session chip on keyboard focus and leaves worker chats read-only', async () => {
  await mount({ timelineWidth: 'focused', foldUserMessages: true }, {
    worker: true, text: request + '\n@session:' + SESSION_ID,
  });
  expect(get('.workbench-shell').dataset.timelineWidth).toBe('focused');
  expect(get('.turn-bubble .is-folded')).toBeTruthy();
  await act(async () => get('.turn-session-link').focus());
  expect(get('.turn-bubble .is-folded')).toBeNull();
  expect(get('.composer-input')).toBeNull();
  expect(bridge.invoke.mock.calls.some(([name]) => name === 'send_prompt' || name === 'steer_prompt')).toBe(false);
});

it.each(['send', 'queue', 'steer'] as const)('leaves the scroll position on %s and still follows when already at the bottom', async (kind) => {
  await mount({ scrollToBottomOnSubmit: false }, { busy: kind === 'steer' });
  const scroll = get('.workbench-scroll');
  Object.defineProperties(scroll, { scrollHeight: { value: 1000 }, clientHeight: { value: 300 } });
  await act(async () => { scroll.scrollTop = 180; scroll.dispatchEvent(new Event('scroll')); });
  expect(get('.jump-latest')).toBeTruthy();
  await type('.composer-input', 'Next message');
  await key('Enter', { altKey: kind === 'queue' }, get('.composer-input'));
  expect(bridge.invoke.mock.calls.some(([name]) => name === (kind === 'steer' ? 'steer_prompt' : 'send_prompt'))).toBe(true);
  expect(scroll.scrollTop).toBe(180);
  expect(get('.jump-latest')).toBeTruthy();
  await act(async () => { scroll.scrollTop = 700; scroll.dispatchEvent(new Event('scroll')); });
  expect(get('.jump-latest')).toBeNull();
});

it.each(['direct', 'shift-click', 'steer', 'queue'] as const)('keeps the reader in place for one %s request', async (mode) => {
  const busy = mode === 'steer' || mode === 'queue';
  await mount({ keymapOverrides: { composerInPlace: ['F3'] }, scrollToBottomOnSubmit: true,
    followUpBehavior: mode === 'queue' ? 'queue' : 'steer' }, { busy });
  const scroll = get('.workbench-scroll');
  Object.defineProperties(scroll, { scrollHeight: { value: 1000 }, clientHeight: { value: 300 } });
  await act(async () => { scroll.scrollTop = 180; scroll.dispatchEvent(new Event('scroll')); });
  const field = get('.composer-input');
  await type('.composer-input', 'Keep this view');
  if (mode === 'shift-click') {
    await act(async () => {
      get('.composer-send').dispatchEvent(new MouseEvent('click', { shiftKey: true, cancelable: true, bubbles: true }));
    });
  } else await key('F3', {}, field);
  expect(document.activeElement === field).toBe(true);
  if (mode === 'queue') {
    expect(queueForSession(loadQueueStore(), SESSION_ID)[0]?.text).toBe('Keep this view');
    displayed = { ...displayed, busy: false, running_session_id: null, running_session_ids: [] };
    await act(async () => bridge.agent?.({ payload: {
      type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1,
    } }));
  }
  const command = mode === 'steer' ? 'steer_prompt' : 'send_prompt';
  expect(bridge.invoke.mock.calls.filter(([name]) => name === command)).toHaveLength(1);
  expect(scroll.scrollTop).toBe(180);
  expect(get('.jump-latest')).toBeTruthy();
  expect(loadPreferences().scrollToBottomOnSubmit).toBe(true);
  if (mode === 'steer') {
    await type('.composer-input', 'Normal steer');
    bridge.invoke.mockResolvedValueOnce({ session_id: SESSION_ID, message_id: 'another-steer' });
    await key('Enter', {}, field);
    expect(scroll.scrollTop).toBe(1000);
    expect(get('.jump-latest')).toBeNull();
  }
});

it.each(['steer', 'queue'] as const)('places one busy request before existing work under the %s preference', async (preference) => {
  saveQueueStore(enqueuePrompt({}, SESSION_ID, 'Already waiting').store);
  await mount({ keymapOverrides: { composerQueueFirst: ['F2'] }, followUpBehavior: preference }, { busy: true });
  await type('.composer-input', 'Do this first');
  const field = get('.composer-input');
  await key('F2', {}, field);
  expect(queueForSession(loadQueueStore(), SESSION_ID).map((entry) => entry.text)).toEqual([
    'Do this first', 'Already waiting',
  ]);
  expect((field as HTMLTextAreaElement).value).toBe('');
  expect(document.activeElement === field).toBe(true);
  expect(bridge.invoke.mock.calls.some(([name]) => name === 'send_prompt' || name === 'steer_prompt')).toBe(false);
  displayed = { ...displayed, busy: false, running_session_id: null, running_session_ids: [] };
  await act(async () => bridge.agent?.({ payload: { type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 } }));
  expect(bridge.invoke).toHaveBeenCalledWith('send_prompt', {
    prompt: 'Do this first',
    queueTarget: { kind: 'chat', workspace: displayed.workspace_path, sessionId: SESSION_ID, createdAt: session().created_at },
  });
  expect(queueForSession(loadQueueStore(), SESSION_ID).map((entry) => entry.text)).toEqual(['Already waiting']);
});

const queueOwner = {
  kind: 'chat' as const, sessionId: SESSION_ID, workspace: '/work/demo', createdAt: session().created_at,
};
const sendHere = '[aria-label="Send the reviewed queued message to the current chat"]';
const sends = () => bridge.invoke.mock.calls.filter(([cmd]) => cmd === 'send_prompt' || cmd === 'send_prompt_to_session');

it.each([
  { source: 'legacy', target: undefined },
  { source: 'moved', target: { ...queueOwner, workspace: '/other/private' } },
  { source: 'replaced', target: { ...queueOwner, createdAt: queueOwner.createdAt - 1 } },
])('requires review of one $source message after a turn finishes, then sends only to the confirmed owner', async ({ target }) => {
  const store = enqueuePrompt({}, SESSION_ID, 'Check before sending', { target }).store;
  saveQueueStore(enqueuePrompt(store, SESSION_ID, 'Still waiting').store);
  await mount({}, { busy: true });
  displayed = { ...displayed, busy: false, running_session_id: null, running_session_ids: [] };
  await act(async () => bridge.agent?.({ payload: { type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 } }));
  expect(sends()).toEqual([]);
  expect(queueForSession(loadQueueStore(), SESSION_ID)).toHaveLength(2);
  await click('.followup-queue-send-next');
  expect(sends()).toEqual([]);
  expect(get(sendHere)).toBeTruthy();
  expect(container.textContent).not.toContain('/other/private');
  await click(sendHere);
  expect(sends()).toEqual([['send_prompt', { prompt: 'Check before sending', queueTarget: queueOwner }]]);
  expect(queueForSession(loadQueueStore(), SESSION_ID).map((item) => item.text)).toEqual(['Still waiting']);
});

it('rejects a transfer notice after editing its message and keeps the original destination on a failed retry', async () => {
  const target = { ...queueOwner, workspace: '/original/private' };
  saveQueueStore(enqueuePrompt({}, SESSION_ID, 'Prior version', { target }).store);
  await mount();
  await click('.followup-queue-send-next');
  await click('.followup-queue-edit');
  await type('.followup-queue-edit-input', 'Reviewed again');
  await click('.followup-queue-edit-save');
  await click(sendHere);
  expect(sends()).toEqual([]);
  await click('.followup-queue-send-next');
  const invoke = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation((name: string, args: unknown) =>
    name === 'send_prompt' ? Promise.reject('Rejected after review') : invoke(name, args));
  await click(sendHere);
  expect(sends()).toEqual([['send_prompt', { prompt: 'Reviewed again', queueTarget: queueOwner }]]);
  expect(queueForSession(loadQueueStore(), SESSION_ID)[0]).toMatchObject({ text: 'Reviewed again', target });
  await click('.followup-queue-send-next');
  expect(get(sendHere)).toBeTruthy();
  expect(sends()).toHaveLength(1);
});

it.each(['same', 'unbound', 'different'] as const)('checks a hidden %s owner before handing off its queue', async (variant) => {
  const id = 'hidden-primary';
  const owner = { ...queueOwner, sessionId: id };
  const target = variant === 'unbound' ? undefined : variant === 'different' ? { ...owner, createdAt: 7 } : owner;
  saveQueueStore(enqueuePrompt({}, id, 'Hidden message', { target }).store);
  const invoke = bridge.invoke.getMockImplementation()!;
  let running = true;
  bridge.invoke.mockImplementation((name: string, args: unknown) => {
    if (name === 'bootstrap') return Promise.resolve({ ...displayed,
      sessions: [session(), session({ id })],
      running_session_ids: running ? [id] : [], running_session_id: running ? id : null,
    });
    if (name === 'send_prompt_to_session') return Promise.resolve({ session_id: id });
    return invoke(name, args);
  });
  await mount();
  running = false;
  await act(async () => bridge.agent?.({ payload: { type: 'turn_finished', session_id: id, reason: 'completed', steps: 1 } }));
  expect(sends()).toEqual(variant === 'same'
    ? [['send_prompt_to_session', { sessionId: id, prompt: 'Hidden message', queueTarget: owner }]] : []);
  expect(queueForSession(loadQueueStore(), id)).toHaveLength(variant === 'same' ? 0 : 1);
  expect(get('.followup-queue')).toBeNull();
});

it('keeps worker transcripts read-only even with both local shortcuts configured', async () => {
  await mount({ keymapOverrides: { composerQueueFirst: ['F2'], composerInPlace: ['F3'] } }, { worker: true });
  await key('F2', {});
  await key('F3', {});
  expect(get('.composer-input')).toBeNull();
  expect(queueForSession(loadQueueStore(), CHILD_SESSION_ID)).toEqual([]);
  expect(bridge.invoke.mock.calls.some(([name]) => name === 'send_prompt' || name === 'steer_prompt')).toBe(false);
});

it('resumes following after a normal send by default', async () => {
  await mount();
  const scroll = get('.workbench-scroll');
  Object.defineProperties(scroll, { scrollHeight: { value: 1000 }, clientHeight: { value: 300 } });
  await act(async () => { scroll.scrollTop = 180; scroll.dispatchEvent(new Event('scroll')); });
  expect(get('.jump-latest')).toBeTruthy();
  await type('.composer-input', 'Jump to my next message');
  await key('Enter', {}, get('.composer-input'));
  expect(scroll.scrollTop).toBe(1000);
  expect(get('.jump-latest')).toBeNull();
});

it('finds formatted reply text and refreshes immediately when the next key follows a DOM change', async () => {
  await mount({ findPreviews: true }, { text: 'subject', reply: 'Run **cargo** test. Run `cargo` test.' });
  await key('f', { code: 'KeyF', ctrlKey: true });
  const input = get('.find-input');
  await type('.find-input', 'run cargo test');
  expect(get('[data-find-status]').textContent).toBe('1 of 2');
  const emphasized = get('.turn-feed strong');
  expect(emphasized.textContent).toBe('cargo');
  const check = vi.spyOn(emphasized, 'matches');
  await key('Enter', {}, input);
  expect(get('[data-find-status]').textContent).toBe('2 of 2');
  expect(check).not.toHaveBeenCalled();
  await act(async () => {
    emphasized.firstChild!.textContent = 'other';
    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
  });
  expect(check).toHaveBeenCalled();
  expect(get('[data-find-status]').textContent).toBe('1 of 1');
  check.mockRestore();
  await click('.find-preview-trigger');
  expect(get('.find-previews mark').textContent).toBe('Run cargo test');
  expect(container.querySelectorAll('.find-previews mark')).toHaveLength(1);
  expect(get('.find-previews [role=option] span[dir]').textContent).toBe('Run other test. Run cargo test.');
});

it.each(['text_delta', 'reasoning_delta'] as const)(
  'reserves one live response line and its actions through the first %s and changing tool status', async eventType => {
    const { readFileSync } = await import('node:fs' as string) as { readFileSync(path: string, encoding: 'utf8'): string };
    const { resolve } = await import('node:path' as string) as { resolve(...parts: string[]): string };
    const css = readFileSync(resolve(expect.getState().testPath!, '../../styles/workbench.css'), 'utf8');
    const style = document.createElement('style');
    style.textContent = css.match(/^\.turn\.is-streaming > \.turn-response[^{}]*\{[^}]*\}/gm)?.join('\n') ?? '';
    document.head.append(style);
    try {
      displayed = snapshot({
        busy: true, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID],
        messages: [userMessage(MESSAGE_ID, 'Review the edits')],
      });
      localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ highReadability: true, reduceMotion: 'on' }));
      await act(async () => root.render(createElement(App)));
      const response = get('.turn.is-streaming > .turn-response');
      const input = get('.composer-input') as HTMLTextAreaElement;
      input.focus();
      await type('.composer-input', 'Draft for later');
      input.setSelectionRange(2, 5, 'backward');
      const stop = get('.composer-stop');
      expect(stop).toBeTruthy();
      expect(response.querySelector('.thinking-row')?.textContent).toContain('Waiting for the first token');
      expect(getComputedStyle(response).minHeight).toBe('54px');
      const message = { session_id: SESSION_ID, message_id: MESSAGE_ID_2 };
      await act(async () => {
        bridge.agent?.({ payload: { type: eventType, ...message, delta: 'Notes' } });
        await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
      });
      expect(response.querySelector('.thinking-row')).toBeNull();
      expect(response.querySelector(eventType === 'text_delta' ? '.turn-copy-button' : '.reasoning')).toBeTruthy();
      for (const pending of [1, 0, 1, 0]) {
        await act(async () => bridge.agent?.({ payload: {
          type: 'tool_input_progress', ...message, pending_calls: pending, argument_bytes: pending * 32768,
        } }));
        const status = get('.composer-status');
        expect(status.textContent).toContain(pending ? 'Preparing tool call · 32 KiB'
          : eventType === 'text_delta' ? 'Responding' : 'Thinking');
        expect(status.getAttribute('aria-live')).toBe('off');
        expect(getComputedStyle(response).minHeight).toBe('54px');
        expect(get('.composer-stop')).toBe(stop);
        expect(document.activeElement).toBe(input);
        expect(input.value).toBe('Draft for later');
        expect([input.selectionStart, input.selectionEnd, input.selectionDirection]).toEqual([2, 5, 'backward']);
      }
      expect(getComputedStyle(response).maxHeight).not.toBe('54px');
    } finally {
      style.remove();
    }
  },
);

it('keeps the selected node through a send, delta and canonical saved turn id', async () => {
  await mount({}, { reply: 'Earlier response' });
  const invoke = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation((name: string, args: unknown) =>
    name === 'send_prompt' ? Promise.resolve({ session_id: SESSION_ID }) : invoke(name, args));
  const prompt = 'Please reply';
  await type('.composer-input', prompt);
  await key('Enter', {}, get('.composer-input'));
  expect(bridge.invoke).toHaveBeenCalledWith('send_prompt', { prompt, displayTarget: queueOwner });

  const delta = (delta: string) => act(async () => {
    bridge.agent?.({ payload: { type: 'text_delta', session_id: SESSION_ID, message_id: 'reply', delta } });
    await new Promise<void>((done) => requestAnimationFrame(() => done()));
  });
  await delta('Selected words');
  const node = get('.md-streaming').firstChild!;
  const article = get('.md-streaming').closest('article')!;
  expect(article.dataset.turnId).toMatch(/^optimistic-/);
  const selection = document.getSelection()!;
  selection.setBaseAndExtent(node, 0, node, 8);
  await delta(' **finish**');
  expect(selection.toString()).toBe('Selected');
  displayed = {
    ...displayed,
    messages: [...displayed.messages, userMessage('second', prompt, 3),
      assistantMessage('reply', [textPart('Selected words **finish**')], 4)],
  };
  await act(async () => bridge.agent?.({ payload: {
    type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1,
  } }));
  expect(get('[data-turn-id="turn-second"]')).toBe(article);
  expect(get('.md-streaming').firstChild).toBe(node);
  expect(selection.toString()).toBe('Selected');
  act(() => {
    selection.removeAllRanges();
    document.dispatchEvent(new Event('selectionchange'));
  });
  expect(get('.md-streaming')).toBeNull();
  expect(article.querySelector('.turn-feed strong')?.textContent).toBe('finish');
});

// Hold the exact frame between overlay unmount and the delayed focus return.
function holdFocusFrames() {
  const frames: FrameRequestCallback[] = [];
  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => frames.push(callback));
  return () => act(() => {
    for (const callback of frames.splice(0)) callback(performance.now());
  });
}

it.each(['user', 'assistant'])('returns a reverse %s selection after searching Commands', async role => {
  await mount({ foldUserMessages: false }, { text: 'Select this prompt', reply: 'Select this reply' });
  await type('.composer-input', 'Keep this draft');
  const editor = get('.composer-input') as HTMLTextAreaElement;
  editor.setSelectionRange(2, 7, 'backward');
  const transcript = get('.workbench-scroll');
  const body = get(role === 'user' ? '.turn-bubble-text' : '.turn-feed .md-body p');
  const node = document.createTreeWalker(body, NodeFilter.SHOW_TEXT).nextNode()!;
  const selection = document.getSelection()!;
  const flush = holdFocusFrames();
  act(() => {
    transcript.focus();
    selection.setBaseAndExtent(node, 6, node, 0);
  });
  const original = resolveQuoteSelection();
  expect(original).toMatchObject({ text: 'Select', role });
  await key('k', { ctrlKey: true, code: 'KeyK' }, transcript);
  const palette = get('.palette-search-input');
  act(() => {
    palette.focus();
    selection.removeAllRanges();
  });
  await type('.palette-search-input', 'file');
  await key('Escape', {}, palette);
  expect(get('.palette-search-input')).toBeNull();
  flush();
  expect(document.activeElement).toBe(transcript);
  expect(selection.anchorNode).toBe(node);
  expect(selection.anchorOffset).toBe(6);
  expect(selection.focusNode).toBe(node);
  expect(selection.focusOffset).toBe(0);
  expect(resolveQuoteSelection()).toEqual(original);
  expect([editor.value, editor.selectionStart, editor.selectionEnd, editor.selectionDirection])
    .toEqual(['Keep this draft', 2, 7, 'backward']);
  expect(bridge.invoke).not.toHaveBeenCalledWith('send_prompt', expect.anything());
});

it.each(['focus', 'selection', 'blur', 'hidden'])(
  'drops the palette passage when %s supersedes its delayed return', async reason => {
    await mount({}, { reply: 'Select another passage' });
    const transcript = get('.workbench-scroll');
    const node = get('.turn-feed .md-body p').firstChild!;
    const selection = document.getSelection()!;
    const flush = holdFocusFrames();
    act(() => {
      transcript.focus();
      selection.setBaseAndExtent(node, 0, node, 6);
    });
    await key('k', { ctrlKey: true, code: 'KeyK' }, transcript);
    const palette = get('.palette-search-input');
    act(() => {
      palette.focus();
      selection.removeAllRanges();
      if (reason === 'blur') window.dispatchEvent(new Event('blur'));
      if (reason === 'hidden') window.dispatchEvent(new Event('truongcode-tray-visibility'));
    });
    await key('Escape', {}, palette);
    if (reason === 'selection') selection.setBaseAndExtent(node, 7, node, 14);
    if (reason === 'focus') act(() => get('.turn-copy-button').focus());
    flush();
    expect(selection.toString()).toBe(reason === 'selection' ? 'another' : '');
    if (reason === 'focus') expect(document.activeElement).toBe(get('.turn-copy-button'));
  });

it.each([
  ['Find', 'f', 'KeyF', '.find-input'],
  ['Quick Open', 'p', 'KeyP', '.quick-open-input'],
  ['Commands', 'k', 'KeyK', '.palette-search-input'],
  ['Models', "'", 'Quote', '.model-picker-search-input'],
])('returns focus after %s only when the user has not moved on', async (_label, shortcut, code, selector) => {
  await mount({}, { reply: 'Select this text' });
  await type('.composer-input', 'Keep this draft');
  const anchor = get('.composer-input');
  const flush = holdFocusFrames();
  const dismiss = async () => {
    act(() => anchor.focus());
    await key(shortcut, { ctrlKey: true, code }, anchor);
    const panel = get(selector);
    expect(panel).toBeTruthy();
    await key('Escape', {}, panel);
    expect(get(selector)).toBeNull();
  };

  await dismiss();
  flush();
  expect(document.activeElement).toBe(anchor);

  await dismiss();
  const text = get('.turn-feed .md-body p').firstChild!;
  const selection = document.getSelection()!;
  selection.setBaseAndExtent(text, 6, text, 0);
  flush();
  expect(selection.toString()).toBe('Select');
  expect(document.activeElement).not.toBe(anchor);
  selection.removeAllRanges();

  await dismiss();
  const destination = get('.turn-copy-button');
  act(() => destination.focus());
  expect(document.activeElement).toBe(destination);
  flush();
  expect(document.activeElement).toBe(destination);
  expect((anchor as HTMLTextAreaElement).value).toBe('Keep this draft');
});

it.each([
  ['Find', 'f', 'KeyF', '.find-input'],
  ['Quick Open', 'p', 'KeyP', '.quick-open-input'],
  ['Commands', 'k', 'KeyK', '.palette-search-input'],
  ['Models', "'", 'Quote', '.model-picker-search-input'],
])('requires a fresh Enter after Escape returns from %s to the prompt', async (_label, shortcut, code, selector) => {
  await mount();
  const prompt = 'Keep this draft';
  const sends = () => bridge.invoke.mock.calls.filter(([name]) => name === 'send_prompt');
  const editor = get('.composer-input') as HTMLTextAreaElement;
  await type('.composer-input', prompt);
  act(() => { editor.focus(); editor.setSelectionRange(2, 6, 'backward'); });
  const flush = holdFocusFrames();
  await key(shortcut, { ctrlKey: true, code }, editor);
  const panel = get(selector);
  act(() => panel.focus());
  await key('Escape', {}, panel);
  flush();
  expect(get(selector)).toBeNull();
  expect(document.activeElement).toBe(editor);
  await key('Enter', {}, editor);
  await key('Enter', { repeat: true }, editor);
  expect(sends()).toEqual([]);
  expect([editor.value, editor.selectionStart, editor.selectionEnd, editor.selectionDirection])
    .toEqual([prompt, 2, 6, 'backward']);
  editor.dispatchEvent(new KeyboardEvent('keyup', { key: 'Escape', bubbles: true }));
  await key('Enter', { repeat: true }, editor);
  expect(sends()).toEqual([]);
  await key('Enter', {}, editor);
  expect(sends()).toEqual([['send_prompt', expect.objectContaining({ prompt })]]);
});

it.each(['/ins', 'Review @missing'])('keeps %s unsent while closing a composer completion with Escape', async prompt => {
  const invoke = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation(async (name: string, args: unknown) => {
    if (name === 'get_composer_menu') return {
      files: [], skills: [], mcp_prompts: [],
      commands: [{ name: 'inspect', template: 'Diagnostic', hint: null, description: 'Inspect', builtin: false }],
    };
    if (name === 'search_workspace_files') return [];
    return invoke(name, args);
  });
  await mount();
  const field = get('.composer-input') as HTMLTextAreaElement;
  const sends = () => bridge.invoke.mock.calls.filter(([name]) => name === 'send_prompt');
  act(() => field.focus());
  await type('.composer-input', prompt);
  const list = get('.composer-popup');
  expect(list?.id).toBe(field.getAttribute('aria-controls'));
  expect(field.getAttribute('aria-expanded')).toBe('true');
  await key('Escape', {}, field);
  expect(get('.composer-popup')).toBeNull();
  expect(field.getAttribute('aria-expanded')).toBe('false');
  expect(document.activeElement).toBe(field);
  await key('Enter', {}, field);
  await key('Enter', { repeat: true }, field);
  expect(sends()).toEqual([]);
  expect(field.value).toBe(prompt);
  field.dispatchEvent(new KeyboardEvent('keyup', { key: 'Escape', bubbles: true }));
  await key('Enter', {}, field);
  expect(sends()).toEqual([['send_prompt', expect.objectContaining({ prompt })]]);
});

it.each([
  ['Home', 'b', 'KeyB', '.home-search-input'],
  ['Search', 'f', 'KeyF', '.search-field-input'],
] as const)('keeps Stop off a hidden chat in %s and restores it on Back', async (view, shortcut, code, selector) => {
  const invoke = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation((name: string, args: unknown) =>
    name === 'cancel_turn' ? Promise.resolve(true) : invoke(name, args));
  const stops = () => bridge.invoke.mock.calls.filter(([name]) => name === 'cancel_turn' || name === 'stop_session_turn');
  await mount({}, { busy: true });
  const original = get('.composer-input') as HTMLTextAreaElement;
  await type('.composer-input', 'Keep this draft');
  act(() => { original.focus(); original.setSelectionRange(2, 8, 'backward'); });
  await key(shortcut, { code, ctrlKey: true, shiftKey: view === 'Search' }, original);
  const search = get(selector) as HTMLInputElement;
  expect(get('.composer-input')).toBeNull();
  act(() => search.focus());
  await type(selector, 'review');
  await key('Escape', {}, search);
  expect(search.value).toBe('');
  await key('Escape', { repeat: true }, search);
  await key('Escape', {}, search);
  await key('g', { code: 'KeyG', ctrlKey: true }, search);
  expect(get(selector)).toBe(search);
  expect(stops()).toEqual([]);

  await key('[', { code: 'BracketLeft', ctrlKey: true }, search);
  const field = get('.composer-input') as HTMLTextAreaElement;
  expect(field.value).toBe('Keep this draft');
  act(() => field.focus());
  if (view === 'Search') await key('g', { code: 'KeyG', ctrlKey: true }, field);
  else await key('Escape', {}, field);
  expect(stops()).toEqual([['cancel_turn', { sessionId: SESSION_ID }]]);
});

it('leaves the running chat alone when Settings owns Escape or Ctrl+G', async () => {
  await mount({}, { busy: true });
  await type('.composer-input', 'Keep this draft');
  await key(',', { code: 'Comma', ctrlKey: true }, get('.composer-input'));
  await act(async () => { await vi.dynamicImportSettled(); });
  const field = get('#settings-search-input');
  const back = get('.settings-back-link');
  expect(get('.composer-input')).toBeNull();
  act(() => field.focus());
  await key('g', { code: 'KeyG', ctrlKey: true }, field);
  act(() => back.focus());
  await key('Escape', {}, back);
  expect(document.activeElement).toBe(back);
  expect(bridge.invoke.mock.calls.map(([name]) => name)).not.toContain('cancel_turn');
  expect(bridge.invoke.mock.calls.map(([name]) => name)).not.toContain('stop_session_turn');
  await click('.settings-back-link');
  expect((get('.composer-input') as HTMLTextAreaElement).value).toBe('Keep this draft');
  expect(get('.composer-stop')).toBeTruthy();
});

it('does not reclaim focus after a newer picker, permission request or window blur', async () => {
  await mount();
  const anchor = get('.composer-input');
  const flush = holdFocusFrames();
  const leaveFind = async () => {
    act(() => anchor.focus());
    await key('f', { ctrlKey: true, code: 'KeyF' }, anchor);
    await key('Escape', {}, get('.find-input'));
    expect(get('.find-input')).toBeNull();
  };
  await leaveFind();
  await key('k', { ctrlKey: true, code: 'KeyK' });
  flush();
  const picker = get('.palette-search-input');
  expect(document.activeElement).toBe(picker);
  await key('Escape', {}, picker);
  flush();

  await leaveFind();
  act(() => { window.dispatchEvent(new Event('blur')); });
  flush();
  expect(document.activeElement).not.toBe(anchor);

  await leaveFind();
  const request = { id: 'next', action: 'read' as const, target: 'note.txt', session_id: SESSION_ID };
  await act(async () => bridge.agent?.({ payload: { type: 'permission_requested', request } }));
  flush();
  expect(get('[role=alertdialog] .permission-target')?.textContent).toBe('note.txt');
  expect(document.activeElement).not.toBe(anchor);
});

it('does not apply a Find return to a new thread after its own focus request has run', async () => {
  await mount();
  const invoke = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation((name: string, args: unknown) =>
    name === 'begin_new_thread' ? Promise.resolve({ ...displayed, session: null, messages: [] }) : invoke(name, args));
  const flush = holdFocusFrames();
  act(() => get('.composer-input').focus());
  await key('f', { ctrlKey: true, code: 'KeyF' });
  await key('Escape', {}, get('.find-input'));
  await key('n', { ctrlKey: true, code: 'KeyN' });
  expect(bridge.invoke).toHaveBeenCalledWith('begin_new_thread');
  expect(get('.turn')).toBeNull();
  const next = get('.composer-input');
  expect(document.activeElement).toBe(next);
  act(() => next.blur());
  flush();
  expect(document.activeElement).toBe(document.body);
});

it('bounds an oversized folded prompt and finds an otherwise unmounted session chip and last line', async () => {
  const text = lines(4600) + '\n@session:' + SESSION_ID + '\nfind-at-the-end';
  await mount({}, { text });
  const body = get('.turn-bubble-text');
  expect(get('.turn-fold-toggle').getAttribute('aria-expanded')).toBe('false');
  expect(body.textContent).toBe(lines(12));
  expect(get('.turn-session-link')).toBeNull();
  await key('f', { code: 'KeyF', ctrlKey: true });
  await type('.find-input', 'find-at-the-end');
  expect(get('[data-find-status]').textContent).toBe('1 of 1');
  expect(get('.turn-session-link').dataset.sessionId).toBe(SESSION_ID);
  await key('Escape', {});
  expect(get('.turn-session-link')).toBeNull();
  expect(body.textContent).toBe(lines(12));
  await click('.turn-fold-toggle');
  expect(body.textContent).toContain('find-at-the-end');
  expect(get('.turn-session-link').dataset.sessionId).toBe(SESSION_ID);
});

it('preserves the complete plain message on context-menu Select all without expanding on mount', async () => {
  const text = lines(3800) + '\ncomplete text';
  await mount({ foldUserMessages: true }, { text });
  const body = get('.turn-bubble-text');
  expect(body.textContent).toBe(lines(12));
  await act(async () => {
    body.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, clientX: 12, clientY: 12, cancelable: true }));
  });
  const select = document.querySelector<HTMLElement>('[data-menu-item="select-all"]')!;
  expect(select).toBeTruthy();
  await act(async () => select.click());
  expect(body.textContent).toBe(text);
  expect(get('.turn-fold-toggle').getAttribute('aria-expanded')).toBe('true');
  expect(window.getSelection()?.toString()).toBe(text);
  const selected = window.getSelection()!.getRangeAt(0);
  expect(selected.startContainer).toBeInstanceOf(Text);
  expect(selected.endContainer).toBeInstanceOf(Text);
  expect(selected.endOffset).toBe((selected.endContainer as Text).length);
  window.getSelection()?.removeAllRanges();
});

it('keeps expanded plain text selectable across containment boundaries and finds hidden chunks', async () => {
  const text = lines(4300) + '\nfinal-needle';
  await mount({ foldUserMessages: false }, { text });
  const body = get('.turn-bubble-text');
  const chunks = body.querySelectorAll<HTMLElement>('.prompt-chunk');
  expect(chunks.length).toBeGreaterThan(1);
  expect(body.textContent).toBe(text);
  expect(get('.turn-fold-toggle')).toBeNull();
  const range = document.createRange();
  range.setStart(chunks[0]!.firstChild!, chunks[0]!.textContent!.length - 8);
  range.setEnd(chunks[1]!.firstChild!, 11);
  const selected = window.getSelection()!;
  selected.removeAllRanges();
  selected.addRange(range);
  expect(resolveQuoteSelection()).toMatchObject({
    role: 'user', text: range.toString().trim(), messageId: 'question',
  });
  selected.removeAllRanges();
  await key('f', { code: 'KeyF', ctrlKey: true });
  await type('.find-input', 'final-needle');
  expect(get('[data-find-status]').textContent).toBe('1 of 1');
  expect(body.textContent).toBe(text);
  await key('Escape', {});
  expect(get('.prompt-chunk')).toBeTruthy();
});

it('offers measured turn tokens on demand without replacing the draft or including them in quoted prose', async () => {
  displayed = snapshot({ models: [model({ cache_in_input: false })], messages: [
    userMessage('q', 'Display a usage report'), assistantMessage('a', [textPart('Only this is prose'), stepMetaPart()]),
    assistantMessage('b', [textPart('Done'), stepMetaPart({ input_tokens: 0, cache_read_tokens: 500, cache_write_tokens: 0 })]),
  ] });
  await act(async () => root.render(createElement(App)));
  expect(get('.turn-tokens')).toBeNull();
  await type('.composer-input', 'Local draft');
  const choose = async (mode: string) => {
    await key('o', { code: 'KeyO', ctrlKey: true });
    await type('.palette-search-input', 'turn tokens');
    await click('.palette-setting-row[aria-label="Turn tokens"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    const field = get('select[aria-label="Turn tokens"]') as HTMLSelectElement;
    expect(field.value).toBe(loadPreferences().turnTokens);
    expect(Array.from(field.options, option => option.text)).toEqual(['Off', 'Summary', 'Detailed']);
    await act(async () => {
      field.value = mode;
      field.dispatchEvent(new Event('change', { bubbles: true }));
    });
    expect(loadPreferences().turnTokens).toBe(mode);
    await click('.settings-back-link');
    expect((get('.composer-input') as HTMLTextAreaElement).value).toBe('Local draft');
  };
  expect(paletteSettings('cache hit')[0]?.label).toBe('Turn tokens');
  await choose('summary');
  const selector = '.turn-tokens-toggle';
  expect(get(selector).getAttribute('aria-expanded')).toBe('false');
  expect(get('.turn-tokens-detail')).toBeNull();
  for (const text of ['2 recorded steps', '615 input', '40 output', '510 cached', '82.9% hit', '655 total']) {
    expect(get(selector).textContent).toContain(text);
  }
  await click(selector);
  const rows = () => Array.from(container.querySelectorAll('.turn-tokens tr'),
    row => Array.from(row.children, cell => cell.textContent));
  expect(rows()).toEqual([
    ['Step', 'Input', 'Output', 'Cached', 'Hit', 'Total'],
    ['1', '115', '20', '10', '8.7%', '135'],
    ['2', '500', '20', '500', '100.0%', '520'],
  ]);
  const range = document.createRange();
  range.selectNodeContents(get('.turn-tokens tbody'));
  const selection = document.getSelection()!;
  selection.removeAllRanges();
  selection.addRange(range);
  expect(resolveQuoteSelection()).toBeNull();
  selection.removeAllRanges();
  const region = get('.turn-tokens [role="region"]');
  region.focus();
  await key('Escape', {}, region);
  expect(document.activeElement).toBe(get(selector));
  expect(rows()).toHaveLength(0);
  await choose('detailed');
  expect(rows()).toHaveLength(3);
  await choose('off');
  expect(get('.turn-tokens')).toBeNull();
  expect(bridge.invoke.mock.calls.some(([id]) => id === 'send_prompt')).toBe(false);
});

it('changes a whole activity preset in one edit and persists a custom preference without replacing the draft', async () => {
  await mount();
  await type('.composer-input', 'Keep this local text');
  await key('o', { code: 'KeyO', ctrlKey: true });
  await type('.palette-search-input', 'timeline detail');
  await click('.palette-setting-row[aria-label="Timeline detail"]');
  await act(async () => { await vi.dynamicImportSettled(); });
  const select = (label: string) => get('select[aria-label="' + label + '"]') as HTMLSelectElement;
  const choose = (label: string, value: string) => act(async () => {
    const field = select(label);
    field.value = value;
    field.dispatchEvent(new Event('change', { bubbles: true }));
  });
  expect(select('Timeline detail').value).toBe('compact');
  await choose('Timeline detail', 'everything');
  expect(loadPreferences()).toMatchObject({ timelineShell: 'expanded', timelineReasoning: 'expanded', timelineTools: 'separate' });
  await click('.settings-activity-options summary');
  await choose('Shell commands', 'hidden');
  expect(select('Timeline detail').value).toBe('custom');
  expect(loadPreferences()).toMatchObject({ timelineShell: 'hidden', timelineReasoning: 'expanded', timelineTools: 'separate' });
  await choose('Timeline detail', 'compact');
  expect(select('Shell commands').value).toBe('grouped');
  await click('.settings-back-link');
  expect((get('.composer-input') as HTMLTextAreaElement).value).toBe('Keep this local text');
});

it.each(['reports', 'jump', 'blur', 'scroll'])('offers exact loaded prompt destinations in Commands (%s)', async mode => {
  const report = '<background-result shell_id="sh_0123aabc" status="exited" exit_code="0">\nprivate output\n</background-result>';
  const file = (id: string, created: number, name: string) => ({
    ...userMessage(id, '', created),
    parts: [{ type: 'document' as const, media_type: 'application/pdf', data: 'JVBERi0x', name }],
  });
  displayed = snapshot({
    messages: [
      userMessage('report1', report, NOW),
      ...(mode === 'reports' ? [] : [
        file(MESSAGE_ID, NOW + 1, 'First private.pdf'),
        assistantMessage('reply', [textPart('Checked')], NOW + 2),
        file(MESSAGE_ID_2, NOW + 3, '最後.pdf'),
      ]),
      userMessage('report2', report, NOW + 4),
    ],
  });
  await act(async () => root.render(createElement(App)));
  await type('.composer-input', 'Draft stays here');
  const open = async (query: string) => {
    await key('k', { ctrlKey: true, shiftKey: true, code: 'KeyK' });
    await type('.palette-search-input', query);
    expect(get('.palette-panel').textContent).not.toMatch(/private output|最後|First private/);
  };
  const input = () => get('.palette-search-input');
  const enter = () => key('Enter', { code: 'Enter' }, input());
  const item = (label: string) => get('.palette-command-row[aria-label="' + label + '"]');
  const scroll = get('.workbench-scroll');
  if (mode === 'reports') {
    expect(get('[data-prompt-turn]')).toBeNull();
    await open('message');
    for (const label of ['Jump to message…', 'Previous message', 'Next message',
      'Jump to first user message', 'Jump to last user message']) {
      expect(item(label).getAttribute('aria-disabled')).toBe('true');
    }
    await type('.palette-search-input', 'First prompt');
    await enter();
    // Never redirect a disabled local jump to Generate title.
    expect(input()).not.toBeNull();
  } else if (mode === 'jump') {
    await open('session.messages_last_user');
    await enter();
    expect(get('[data-prompt-turn][aria-current]')?.dataset.turnId).toBe('turn-' + MESSAGE_ID_2);
    expect(get('[data-prompt-focus]')).not.toBeNull();
    expect(container.textContent).toContain('Prompt 2 of 2 loaded');
    await open('First prompt');
    await act(async () => item('Jump to first user message').click());
    expect(get('[data-prompt-turn][aria-current]')?.dataset.turnId).toBe('turn-' + MESSAGE_ID);
    expect(container.textContent).toContain('Prompt 1 of 2 loaded');
  } else {
    await open('session.message.user.previous');
    const command = item('Previous message');
    expect(command.getAttribute('aria-selected')).toBe('true');
    await act(async () => {
      if (mode === 'blur') window.dispatchEvent(new Event('blur'));
      else {
        const saved = scroll.scrollTop;
        for (const top of [saved + 40, saved]) {
          scroll.scrollTop = top;
          scroll.dispatchEvent(new Event('scroll'));
        }
      }
    });
    await enter();
    expect(command.getAttribute('aria-disabled')).toBe('true');
    expect(get('[data-prompt-turn][aria-current]')).toBeNull();
    expect(input()).not.toBeNull();
  }
  expect((get('.composer-input') as HTMLTextAreaElement).value).toBe('Draft stays here');
  expect(bridge.invoke.mock.calls.map(([name]) => name)).not.toContain('send_prompt');
});

it.each(['accept', 'scroll', 'session', 'blur', 'permission'])('rechecks the exact pinned activity on Commands (%s)', async mode => {
  displayed = snapshot({
    messages: [
      userMessage(MESSAGE_ID, 'Check two files', NOW),
      assistantMessage(MESSAGE_ID_2, [
        toolCallPart('a', 'read', { path: 'a' }), toolCallPart('b', 'read', { path: 'b' }),
      ], NOW + 1),
      toolMessage('dddddddd-dddd-4ddd-8ddd-dddddddddddd', [
        toolResultPart('a', 'read', 'private output'), toolResultPart('b', 'read', 'another output'),
      ], NOW + 2),
    ],
  });
  await act(async () => root.render(createElement(App)));
  await click('.tool-summary-toggle');
  const scroll = get('.workbench-scroll');
  scroll.getBoundingClientRect = () => new DOMRect(0, 60, 400, 240);
  get('.tool-timeline').getBoundingClientRect = () => new DOMRect(0, -120, 400, 500);
  const row = get('.tool-summary-row');
  row.style.position = 'sticky';
  row.getBoundingClientRect = () => new DOMRect(0, get('.tool-steps') ? 60 : -120, 400, 32);
  const button = get('.tool-summary-toggle');
  button.getBoundingClientRect = () => new DOMRect(0, 61, 120, 30);
  scroll.scrollTop = 250;
  await key('k', { ctrlKey: true, shiftKey: true, code: 'KeyK' });
  await type('.palette-search-input', 'session.group.collapse');
  const command = get('.palette-command-row[aria-label="Collapse group"]');
  expect(command.getAttribute('aria-selected')).toBe('true');
  expect(get('.palette-panel').textContent).not.toContain('private output');
  const field = get('.palette-search-input');
  if (mode === 'scroll') {
    await act(async () => {
      scroll.scrollTop = 130;
      scroll.dispatchEvent(new Event('scroll'));
      scroll.scrollTop = 250;
      scroll.dispatchEvent(new Event('scroll'));
    });
  } else if (mode === 'session') {
    // Even if the final session metadata matches again before the next render.
    await act(async () => {
      for (const updated_at of [NOW, displayed.session!.updated_at]) {
        bridge.agent?.({ payload: { type: 'session_updated', session_id: SESSION_ID, updated_at } });
      }
    });
  } else if (mode === 'blur') {
    await act(async () => { window.dispatchEvent(new Event('blur')); });
  } else if (mode === 'permission') {
    await act(async () => bridge.agent?.({ payload: { type: 'permission_requested', request: {
      id: 'approval', session_id: SESSION_ID, action: 'read', target: 'scope',
    } } }));
  }
  await key('Enter', { code: 'Enter' }, field);
  if (mode === 'accept') {
    expect(get('.palette-panel')).toBeNull();
    expect(button.getAttribute('aria-expanded')).toBe('false');
    expect(get('.tool-steps')).toBeNull();
    expect(scroll.scrollTop).toBe(70);
  } else {
    await act(async () => command.click());
    if (mode !== 'permission') {
      expect(command.getAttribute('aria-disabled')).toBe('true');
      expect(get('.palette-panel')).not.toBeNull();
    }
    expect(button.getAttribute('aria-expanded')).toBe('true');
  }
  expect(bridge.invoke.mock.calls.map(([name]) => name)).not.toContain('send_prompt');
});

async function readerTabs(rememberTranscriptPosition = false, activity?: 'compact' | 'expanded') {
  const chats = [session(), session({ id: SESSION_ID_2, title: 'Other chat' })];
  const detail = (index: number) => {
    const selected = chats[index]!;
    return snapshot({
      session: selected, sessions: chats,
      messages: [
        userMessage(MESSAGE_ID, request, NOW, selected.id),
        ...(activity ? [
          assistantMessage(MESSAGE_ID_2, [reasoningPart('Sensitive reasoning'),
            toolCallPart('private-call', 'bash', { command: 'inspect' })], NOW + 1, selected.id),
          toolMessage('dddddddd-dddd-4ddd-8ddd-dddddddddddd',
            [toolResultPart('private-call', 'bash', 'Sensitive result')], NOW + 1, selected.id),
        ] : [assistantMessage(MESSAGE_ID_2, [textPart('Saved answer')], NOW + 1, selected.id)]),
      ],
    });
  };
  displayed = detail(0);
  const reload = detail(0);
  reload.messages.push(userMessage('cccccccc-cccc-4ccc-8ccc-cccccccccccc', 'Added while away', NOW + 2));
  const fallback = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation(async (name, args) => {
    if (name === 'load_session') return args.sessionId === SESSION_ID ? reload : detail(1);
    return fallback(name, args);
  });
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    openTabs: chats.map((chat, index) => ({ id: 'tab-' + index, sessionId: chat.id })),
    activeTabId: 'tab-0', scrollToBottomOnSubmit: true, reduceMotion: 'off', rememberTranscriptPosition,
    ...(activity === 'expanded' && { timelineReasoning: 'expanded', timelineShell: 'expanded' }),
  }));
  await act(async () => root.render(createElement(App)));
}

it.each(['compact', 'expanded'] as const)('restores only explicit %s disclosures for an exact chat', async mode => {
  const digest = vi.spyOn(recordings, 'attachmentDigest');
  const expanded = mode === 'expanded';
  const state = () => ({
    reasoning: (get('details.reasoning') as HTMLDetailsElement).open,
    group: get('.tool-summary-toggle').getAttribute('aria-expanded') === 'true',
    preview: !!get('.tool-preview'),
  });
  async function visit(index: number) {
    await click('[role=tab][data-tab-id="tab-' + index + '"]');
    await act(async () => { await Promise.all(digest.mock.results.map(item => item.value)); });
  }
  try {
    await readerTabs(false, mode);
    const initial = { reasoning: expanded, group: expanded, preview: expanded };
    expect(state()).toEqual(initial);
    expect(digest).not.toHaveBeenCalled();
    await click('details.reasoning summary');
    if (!expanded) await click('.tool-summary-toggle');
    await click('.tool-expand[aria-expanded]');
    const chosen = { reasoning: !expanded, group: true, preview: !expanded };
    expect(state()).toEqual(chosen);
    // Chat two deliberately shares the complete turn, call and result IDs.
    await visit(1);
    expect(state()).toEqual(initial);
    await visit(0);
    expect(state()).toEqual(chosen);
    await click('.tool-summary-toggle');
    await visit(1);
    await visit(0);
    expect(state()).toEqual({ ...chosen, group: false, preview: false });
    await click('.tool-summary-toggle');
    expect(state()).toEqual(chosen);
    expect(JSON.stringify([localStorage, sessionStorage])).not.toMatch(/Sensitive|private-call/);
    expect(bridge.invoke.mock.calls.some(([cmd]) => cmd === 'send_prompt' || cmd === 'run_tool')).toBe(false);
  } finally {
    digest.mockRestore();
  }
});

it('stages a new Windows reading visit through typing and completes it for keyboard navigation', async () => {
  vi.stubGlobal('navigator', { platform: 'Win32', userAgent: 'Windows NT' });
  vi.stubGlobal('requestAnimationFrame', vi.fn(() => 42));
  vi.stubGlobal('cancelAnimationFrame', vi.fn());
  const digests = vi.spyOn(crypto.subtle, 'digest');
  const reads = vi.spyOn(Storage.prototype, 'getItem');
  const chat = session();
  const id = (i: number) => '11111111-1111-4111-8111-' + String(i).padStart(12, '0');
  displayed = snapshot({ session: chat, sessions: [chat], messages: Array.from({ length: 192 }, (_, i) => [
    userMessage(id(2 * i), 'Question ' + i, NOW + 2 * i),
    assistantMessage(id(2 * i + 1), [textPart('Reply ' + i)], NOW + 2 * i + 1),
  ]).flat() });
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ rememberTranscriptPosition: true, screenReader: 'off' }));
  try {
    await act(async () => root.render(createElement(App)));
    await act(async () => { await Promise.all(digests.mock.results.map(result => result.value)); });
    const turns = get('.turns');
    expect(turns.dataset.turnStart).toBe('160');
    const last = turns.lastElementChild;
    await type('textarea.composer-input', 'Draft stays here');
    expect(turns.children).toHaveLength(32);
    await key('Home', {}, get('.workbench-scroll'));
    expect(turns.children).toHaveLength(192);
    expect(turns.lastElementChild).toBe(last);
    expect(turns.firstElementChild?.textContent).toContain('Question 0');
    expect(get('textarea.composer-input')).toHaveProperty('value', 'Draft stays here');
    expect(reads.mock.calls.filter(([name]) => name === TRANSCRIPT_PLACES_KEY)).toHaveLength(1);
  } finally {
    digests.mockRestore();
    reads.mockRestore();
  }
});

it('returns to a saved reply on a new App mount, clears it on opt-out and never fetches history for restoration', async () => {
  const digests = vi.spyOn(crypto.subtle, 'digest');
  let count = 0;
  async function settle() {
    while (count < digests.mock.results.length) {
      const batch = digests.mock.results.slice(count);
      count += batch.length;
      await act(async () => { await Promise.all(batch.map(result => result.value)); });
    }
  }
  const scroll = () => get('.workbench-scroll');
  const size = (property: 'scrollHeight' | 'clientHeight', value: number) => {
    const fallback = Object.getOwnPropertyDescriptor(Element.prototype, property)!.get!;
    return vi.spyOn(Element.prototype, property, 'get').mockImplementation(function (this: Element) {
      return this.matches('.workbench-scroll') ? value : fallback.call(this);
    });
  };
  const height = size('clientHeight', 360);
  const total = size('scrollHeight', 1800);
  const original = HTMLElement.prototype.getBoundingClientRect;
  let promptHeight = 200;
  const layout = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect')
    .mockImplementation(function (this: HTMLElement) {
      if (this.matches('.workbench-scroll')) return new DOMRect(0, 0, 640, 360);
      if (this.matches('[data-turn-id]')) return new DOMRect(0, (this.previousElementSibling ? 1456 : 0) - scroll().scrollTop, 640, 1440);
      if (this.matches('.turn-response')) return new DOMRect(0, promptHeight - scroll().scrollTop, 640, 1100);
      return original.call(this);
    });
  const read = (top: number) => act(async () => {
    scroll().scrollTop = top;
    scroll().dispatchEvent(new Event('scroll'));
    window.dispatchEvent(new Event('pagehide'));
  });
  try {
    await readerTabs(true);
    await settle();
    expect(localStorage.getItem(TRANSCRIPT_PLACES_KEY)).toBeNull();
    await read(260);
    const raw = localStorage.getItem(TRANSCRIPT_PLACES_KEY)!;
    expect(raw).not.toMatch(/Saved answer|Line 1|work\/demo/);
    expect(JSON.parse(raw).rows).toMatchObject([{ session: SESSION_ID, area: 'response', offset: -60 }]);
    act(() => root.unmount());
    promptHeight = 280;
    displayed.messages.push(userMessage('cccccccc-cccc-4ccc-8ccc-cccccccccccc', 'Added while away', NOW + 2));
    root = createRoot(container);
    await act(async () => root.render(createElement(App)));
    await settle();
    expect(scroll().scrollTop).toBe(340);
    expect(get('.jump-latest')).not.toBeNull();
    expect(bridge.invoke.mock.calls.filter(([cmd]) => cmd === 'load_session' || cmd === 'open_session_anywhere')).toEqual([]);
    // Jumping to a final prompt can pin to the end with its announcement still active.
    await act(async () => { scroll().focus(); });
    await key(']', { code: 'BracketRight', ctrlKey: true, altKey: true }, scroll());
    expect(scroll().scrollTop).toBe(1440);
    expect(JSON.parse(localStorage.getItem(TRANSCRIPT_PLACES_KEY)!).rows).toEqual([]);
    await read(330);
    expect(JSON.parse(localStorage.getItem(TRANSCRIPT_PLACES_KEY)!).rows[0].offset).toBe(-50);
    await read(1440);
    expect(JSON.parse(localStorage.getItem(TRANSCRIPT_PLACES_KEY)!).rows).toEqual([]);
    await read(320);
    await key('o', { code: 'KeyO', ctrlKey: true });
    await type('.palette-search-input', 'remember reading position');
    await click('.palette-setting-row[aria-label="Remember reading position"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await click('[role="switch"][aria-label="Remember reading position"]');
    expect(loadPreferences().rememberTranscriptPosition).toBe(false);
    expect(localStorage.getItem(TRANSCRIPT_PLACES_KEY)).toBeNull();
    await click('.settings-back-link');
    await read(440);
    expect(localStorage.getItem(TRANSCRIPT_PLACES_KEY)).toBeNull();
  } finally {
    layout.mockRestore();
    height.mockRestore();
    total.mockRestore();
    digests.mockRestore();
  }
});

it('restores the reply offset in each tab after more messages arrive, then follows an explicit send', async () => {
  await readerTabs();
  const scroller = get('.workbench-scroll');
  Object.defineProperties(scroller, {
    clientHeight: { value: 360 }, scrollHeight: { value: 1840 },
  });
  scroller.getBoundingClientRect = () => new DOMRect(20, 30, 640, 360);
  const row = (y: number, size: number) => new DOMRect(20, 30 + y - scroller.scrollTop, 640, size);
  const original = HTMLElement.prototype.getBoundingClientRect;
  const layout = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect')
    .mockImplementation(function (this: HTMLElement) {
      const turn = this.closest('[data-turn-id]');
      if (!turn) return original.call(this);
      const promptHeight = scroller.querySelectorAll('[data-turn-id]').length === 1 ? 250 : 480;
      const start = turn.previousElementSibling ? 1320 : 0;
      if (this === turn) return row(start, promptHeight + 820);
      if (this.classList.contains('turn-request-row')) return row(start, promptHeight);
      if (this.classList.contains('turn-response')) return row(start + promptHeight, 820);
      return original.call(this);
    });
  const visit = (index: number) => click('[role="tab"][data-tab-id="tab-' + index + '"]');
  const read = (top: number) => act(async () => {
    scroller.scrollTop = top;
    scroller.dispatchEvent(new Event('scroll'));
  });
  try {
    await read(280);
    await visit(1);
    expect(scroller.scrollTop).toBe(1840);
    await read(450);
    await visit(0);
    expect(scroller.textContent).toContain('Added while away');
    expect(scroller.scrollTop).toBe(510);
    expect(get('.jump-latest')).toBeTruthy();
    await visit(1);
    expect(scroller.scrollTop).toBe(450);
    await type('.composer-input', 'Continue');
    await key('Enter', {}, get('.composer-input'));
    expect(scroller.scrollTop).toBe(1840);
    expect(get('.jump-latest')).toBeNull();
  } finally {
    layout.mockRestore();
  }
});

it.each([
  ['on', false, 'auto'],
  ['off', true, 'smooth'],
  ['system', true, 'auto'],
  ['system', false, 'smooth'],
] as const)('honors reduced motion %s (system %s) when returning to the latest turn', async (reduceMotion, reduced, behavior) => {
  await mount({ reduceMotion });
  vi.stubGlobal('matchMedia', () => ({ matches: reduced, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  const scroll = get('.workbench-scroll');
  Object.defineProperties(scroll, { scrollHeight: { value: 1000 }, clientHeight: { value: 300 } });
  const move = scroll.scrollTo = vi.fn();
  await act(async () => { scroll.scrollTop = 180; scroll.dispatchEvent(new Event('scroll')); });
  await click('.jump-latest');
  expect(move).toHaveBeenCalledWith({ top: 1000, behavior });
});

it('moves keyboard focus to the transcript before Jump to latest unmounts without closing Find', async () => {
  await mount({ reduceMotion: 'on' });
  const log = get('.workbench-scroll');
  const draft = get('.composer-input') as HTMLTextAreaElement;
  await type('.composer-input', 'Local draft');
  draft.setSelectionRange(1, 6, 'backward');
  await key('f', { code: 'KeyF', ctrlKey: true });
  await type('.session-find-bar .find-input', 'no such match');
  const query = get('.session-find-bar .find-input') as HTMLInputElement;
  query.setSelectionRange(4, 6, 'forward');
  Object.defineProperties(log, { scrollHeight: { value: 1000 }, clientHeight: { value: 300 } });
  const move = log.scrollTo = vi.fn();
  await act(async () => { log.scrollTop = 180; log.dispatchEvent(new Event('scroll')); });
  const latest = get('.jump-latest');
  const edge = log.nextElementSibling;
  expect(edge?.hasAttribute('hidden')).toBe(true);
  expect(latest.previousElementSibling).toBe(edge);
  await act(async () => { latest.focus(); });
  expect(document.activeElement).toBe(latest);
  await click('.jump-latest');
  expect(latest.isConnected).toBe(false);
  expect(log.nextElementSibling).toBe(edge);
  expect(document.activeElement).toBe(log);
  expect(move).toHaveBeenCalledWith({ top: 1000, behavior: 'auto' });
  expect(query.isConnected).toBe(true);
  expect([query.value, query.selectionStart, query.selectionEnd]).toEqual(['no such match', 4, 6]);
  expect([draft.value, draft.selectionStart, draft.selectionEnd, draft.selectionDirection])
    .toEqual(['Local draft', 1, 6, 'backward']);
  await key('F6', {}, log);
  expect(document.activeElement).toBe(draft);
});

it.each([false, true])('jumps above an inline question while preserving both drafts (minimized %s)', async minimized => {
  const fallback = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation(async (name, args) => name === 'pending_questions' ? [{
    id: 'inline', session_id: SESSION_ID, call_id: 'test', created_at: NOW,
    questions: [{ header: 'Location', question: 'Where?', multiple: false, custom: true, options: [] }],
  }] : fallback(name, args));
  await mount({ reduceMotion: 'on' }, { busy: true });
  const log = get('.workbench-scroll');
  const draft = get('.composer-input') as HTMLTextAreaElement;
  const field = get('.question-other-input') as HTMLTextAreaElement;
  await type('.composer-input', 'Local draft');
  draft.setSelectionRange(1, 6, 'backward');
  await type('.question-other-input', 'Local answer');
  if (minimized) await click('.question-toggle');
  Object.defineProperties(log, { scrollHeight: { value: 1000 }, clientHeight: { value: 300 } });
  const move = log.scrollTo = vi.fn();
  await act(async () => { log.scrollTop = 180; log.dispatchEvent(new Event('scroll')); });
  const latest = get('.jump-latest');
  await act(async () => { latest.focus(); });
  await click('.jump-latest');
  expect(move).toHaveBeenCalledExactlyOnceWith({ top: 1000, behavior: 'auto' });
  expect(latest.isConnected).toBe(false);
  expect(document.activeElement).toBe(log);
  expect(get('.question-dock').hasAttribute('data-minimized')).toBe(minimized);
  expect(get('.question-other-input')).toBe(field);
  expect(field.value).toBe('Local answer');
  expect([draft.value, draft.selectionStart, draft.selectionEnd, draft.selectionDirection])
    .toEqual(['Local draft', 1, 6, 'backward']);
  expect(bridge.invoke.mock.calls.some(([name]) =>
    ['answer_question', 'skip_question', 'send_prompt', 'steer_prompt', 'cancel_turn'].includes(name))).toBe(false);
});

it('keeps the prompt caret on pointer Jump to latest and refuses a covered button', async () => {
  await mount({}, { busy: true });
  const log = get('.workbench-scroll');
  Object.defineProperties(log, { scrollHeight: { value: 1000 }, clientHeight: { value: 300 } });
  const move = log.scrollTo = vi.fn();
  await type('.composer-input', 'Local draft');
  const draft = get('.composer-input') as HTMLTextAreaElement;
  await act(async () => {
    log.scrollTop = 180;
    log.dispatchEvent(new Event('scroll'));
    draft.focus();
    draft.setSelectionRange(1, 6, 'backward');
  });
  const latest = get('.jump-latest');
  const modal = document.createElement('div');
  modal.setAttribute('role', 'alertdialog');
  container.append(modal);
  await click('.jump-latest');
  expect(move).not.toHaveBeenCalled();
  expect(latest.isConnected).toBe(true);
  modal.remove();
  expect(latest.dispatchEvent(new MouseEvent('mousedown', { button: 0, bubbles: true, cancelable: true }))).toBe(false);
  await click('.jump-latest');
  expect(move).toHaveBeenCalledOnce();
  expect(document.activeElement).toBe(draft);
  expect([draft.value, draft.selectionStart, draft.selectionEnd, draft.selectionDirection])
    .toEqual(['Local draft', 1, 6, 'backward']);
  expect(bridge.invoke.mock.calls.some(([cmd]) => ['send_prompt', 'steer_prompt', 'cancel_turn'].includes(cmd))).toBe(false);
});

it.each(['wheel', 'pointerdown', 'touchstart', 'keyboard', 'scrollend', 'timeout'])(
  'hides Jump to latest during smooth motion and rechecks the reader on %s', async end => {
    await mount({ reduceMotion: 'off' });
    const log = get('.workbench-scroll');
    Object.defineProperties(log, { scrollHeight: { value: 1000 }, clientHeight: { value: 300 } });
    const move = log.scrollTo = vi.fn();
    const scroll = (top: number) => act(async () => { log.scrollTop = top; log.dispatchEvent(new Event('scroll')); });
    await scroll(130);
    const button = get('.jump-latest');
    await act(async () => { button.focus(); });
    if (end === 'timeout') vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    try {
      await click('.jump-latest');
      expect(move).toHaveBeenCalledWith({ top: 1000, behavior: 'smooth' });
      expect(button.isConnected).toBe(false);
      for (const top of [190, 310, 500]) {
        await scroll(top);
        expect(get('.jump-latest')).toBeNull();
      }
      // A descendant code scroller can finish while the outer trip continues.
      await act(async () => { get('.turn').dispatchEvent(new Event('scrollend')); });
      expect(get('.jump-latest')).toBeNull();
      if (end === 'timeout') {
        await act(async () => { await vi.advanceTimersByTimeAsync(1999); });
        expect(get('.jump-latest')).toBeNull();
        await act(async () => { await vi.advanceTimersByTimeAsync(1); });
      } else if (end === 'keyboard') await key('PageUp', {}, log);
      else await act(async () => { log.dispatchEvent(new Event(end)); });
      expect(get('.jump-latest')).not.toBeNull();
      expect(log.scrollTop).toBe(500);
      if (end === 'timeout' || end === 'scrollend') expect(move).toHaveBeenCalledTimes(1);
      else expect(move).toHaveBeenLastCalledWith({ top: 500, behavior: 'instant' });
      expect(document.activeElement).toBe(log);
      await scroll(700);
      expect(get('.jump-latest')).toBeNull();
    } finally {
      if (end === 'timeout') vi.useRealTimers();
    }
  },
);

it('keeps an open Find query and ignores unrelated updates during a smooth keyboard return', async () => {
  await mount({ reduceMotion: 'off' });
  await key('f', { code: 'KeyF', ctrlKey: true });
  await type('.session-find-bar .find-input', 'no such match');
  const query = get('.session-find-bar .find-input') as HTMLInputElement;
  const log = get('.workbench-scroll');
  Object.defineProperties(log, { scrollHeight: { value: 1000 }, clientHeight: { value: 300 } });
  log.scrollTo = vi.fn();
  const scroll = (top: number) => act(async () => { log.scrollTop = top; log.dispatchEvent(new Event('scroll')); });
  await scroll(110);
  await act(async () => { get('.jump-latest').focus(); });
  await click('.jump-latest');
  await scroll(260);
  await type('.composer-input', 'Local edits');
  await scroll(380);
  expect(get('.jump-latest')).toBeNull();
  // A new Find destination owns scrolling even before the old trip ends.
  await type('.session-find-bar .find-input', 'Line 7');
  await scroll(160);
  expect(get('.jump-latest')).not.toBeNull();
  expect(query.value).toBe('Line 7');
  expect((get('.composer-input') as HTMLTextAreaElement).value).toBe('Local edits');
});

it('isolates a final native animation frame if the user switches tabs during Jump to latest', async () => {
  await readerTabs();
  const source = get('.workbench-scroll');
  Object.defineProperties(source, { scrollHeight: { value: 1000 }, clientHeight: { value: 300 } });
  const move = source.scrollTo = vi.fn();
  await act(async () => { source.scrollTop = 150; source.dispatchEvent(new Event('scroll')); });
  await click('.jump-latest');
  expect(move).toHaveBeenCalledWith({ top: 1000, behavior: 'smooth' });
  await act(async () => { source.scrollTop = 280; source.dispatchEvent(new Event('scroll')); });
  await click('[role="tab"][data-tab-id="tab-1"]');
  const target = get('.workbench-scroll');
  expect(target).not.toBe(source);
  expect(source.isConnected).toBe(false);
  expect(move).toHaveBeenLastCalledWith({ top: 280, behavior: 'instant' });
  await act(async () => { source.scrollTop = 312; source.dispatchEvent(new Event('scroll')); });
  expect(get('.jump-latest')).toBeNull();
  await click('[role="tab"][data-tab-id="tab-0"]');
  expect(get('.workbench-scroll')).toBe(target);
  expect(get('.jump-latest')).toBeNull();
});

it('returns to a verified open prompt in its original chat and honors a changed folding preference', async () => {
  const digest = vi.spyOn(recordings, 'attachmentDigest');
  await readerTabs();
  const visit = async (index: number) => {
    await click('[role="tab"][data-tab-id="tab-' + index + '"]');
    await act(async () => { await Promise.all(digest.mock.results.map(result => result.value)); });
  };
  const toggle = () => get('.turn-fold-toggle');
  await click('.turn-fold-toggle');
  expect(toggle().textContent).toBe('Show less');
  await visit(1);
  // The fixture deliberately reuses the same message ID and text.
  expect(toggle().textContent).toBe('Read more');
  await visit(0);
  expect(toggle().textContent).toBe('Show less');
  for (const enabled of [false, true]) {
    await key('o', { code: 'KeyO', ctrlKey: true });
    await type('.palette-search-input', 'wrap code');
    await click('.palette-setting-row[aria-label="Wrap code blocks"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await click('[role="switch"][aria-label="Collapse long messages"]');
    await click('.settings-back-link');
    expect(loadPreferences().foldUserMessages).toBe(enabled);
    if (!enabled) expect(toggle()).toBeNull();
    else expect(toggle().textContent).toBe('Read more');
  }
  await visit(1);
  await visit(0);
  expect(toggle().textContent).toBe('Read more');
  expect(digest).toHaveBeenCalledTimes(2);
  expect(JSON.stringify(localStorage)).not.toContain('Line 13');
});

/** Real application close flow, with only the native Range layout stubbed. */
async function visibleFind(worker: boolean, run: (scroller: HTMLElement, flush: () => void) => Promise<void>) {
  await mount({ foldUserMessages: true }, { worker, text: lines(4400) + '\nlast line', reply: 'here is **a hit**' });
  const scroller = get('.workbench-scroll');
  Object.defineProperties(scroller, { clientHeight: { value: 540 }, scrollHeight: { value: 2300 } });
  scroller.getBoundingClientRect = () => new DOMRect(0, 0, 700, 540);
  get('[data-turn-id]').getBoundingClientRect = () => new DOMRect(0, 20, 700, 400);
  get('.turn-request-row').getBoundingClientRect = () => new DOMRect(0, 20, 700, 240);
  get('.turn-response').getBoundingClientRect = () => new DOMRect(0, 260, 700, 160);
  const original = Object.getOwnPropertyDescriptor(Range.prototype, 'getClientRects');
  Object.defineProperty(Range.prototype, 'getClientRects', {
    configurable: true, value: () => [new DOMRect(15, 190 - scroller.scrollTop, 60, 12)],
  });
  try {
    act(() => { window.dispatchEvent(new Event('focus')); });
    await run(scroller, holdFocusFrames());
  } finally {
    if (original) Object.defineProperty(Range.prototype, 'getClientRects', original);
    else Reflect.deleteProperty(Range.prototype, 'getClientRects');
  }
}

it.each([false, true])('hands off only on explicit Find close in a worker or primary chat (worker %s)', async worker => {
  await visibleFind(worker, async (scroller, flush) => {
    for (const prompt of [true, false]) {
      act(() => scroller.focus());
      await key('f', { code: 'KeyF', ctrlKey: true }, scroller);
      await type('.find-input', prompt ? 'last line' : 'is a hit');
      flush();
      expect(get('[data-find-status]').textContent).toBe('1 of 1');
      expect(document.activeElement).toBe(get('.find-input'));
      expect(get('[data-find-focus]')).toBeNull();
      if (prompt) await key('Escape', {}, get('.find-input'));
      else await click('.find-close');
      expect(get('.find-input')).toBeNull();
      flush();
      const heading = get('[data-find-focus]');
      expect(document.activeElement).toBe(heading);
      expect(heading.tabIndex).toBe(-1);
      expect(heading.getAttribute('aria-label')).toBe((prompt ? 'Prompt' : 'Reply') + ' · Turn 1 of 1 loaded');
      expect(get('.turn-bubble-text').textContent).toBe(lines(12));
      expect(heading.closest(prompt ? '.turn-request-row' : '.turn-response')).toBeTruthy();
      scroller.scrollTop += 50;
      await act(async () => { scroller.dispatchEvent(new Event('scroll')); });
      expect(document.activeElement).toBe(scroller);
      expect(get('[data-find-focus]')).toBeNull();
    }
  });
});

it.each(['exact', 'refold', 'focus', 'permission', 'stale'])(
  'selects the painted Find range only on an explicit current keyboard action (%s)', async reason => {
    await visibleFind(false, async (scroller, flush) => {
      const original = Object.getOwnPropertyDescriptor(document, 'elementsFromPoint');
      await type('.composer-input', 'keep this draft');
      const editor = get('.composer-input') as HTMLTextAreaElement;
      act(() => { editor.focus(); editor.setSelectionRange(3, 7, 'backward'); });
      const prompt = reason === 'refold';
      await key('f', { code: 'KeyF', ctrlKey: true }, editor);
      await type('.find-input', prompt ? 'last line' : 'IS A HIT');
      flush();
      const mark = get('[data-find-current]');
      mark.getBoundingClientRect = () => new DOMRect(15, 190 - scroller.scrollTop, 60, 12);
      Object.defineProperty(document, 'elementsFromPoint', {
        configurable: true, value: () => [get(prompt ? '.turn-bubble-text' : '.turn-feed strong')],
      });
      try {
        const input = get('.find-input');
        expect(document.activeElement).toBe(input);
        await key('F10', { shiftKey: true }, input);
        const action = document.querySelector<HTMLButtonElement>('[data-menu-item="select-match"]')!;
        expect(action).toBeTruthy();
        await key('End', {}, document.activeElement!);
        expect(document.activeElement).toBe(action);
        if (reason === 'stale') mark.dataset.findMatch = '7';
        await act(async () => action.click());
        expect(document.getSelection()?.isCollapsed).toBe(true);
        if (reason === 'focus') act(() => editor.focus());
        if (reason === 'permission') {
          const request = { id: 'test', action: 'read' as const, target: 'workspace.txt', session_id: SESSION_ID };
          await act(async () => bridge.agent?.({ payload: { type: 'permission_requested', request } }));
        }
        flush();
        if (reason === 'exact') {
          expect(document.activeElement).toBe(scroller);
          expect(resolveQuoteSelection()).toMatchObject({ role: 'assistant', text: 'is a hit', messageId: 'answer' });
          expect(get('.find-input')).toBeNull();
          expect(get('.composer-quote-text')).toBeNull();
          expect(get('.side-question')).toBeNull();
        } else {
          expect(document.getSelection()?.isCollapsed).toBe(true);
          if (reason === 'stale') expect(document.activeElement).toBe(input);
          if (reason === 'focus') expect(document.activeElement).toBe(editor);
          if (reason === 'refold') {
            expect(get('.turn-bubble-text').classList.contains('is-folded')).toBe(true);
            expect(document.activeElement).toBe(scroller);
          }
          if (reason === 'permission') expect(get('[role=alertdialog] .permission-target')?.textContent).toBe('workspace.txt');
        }
        expect([editor.value, editor.selectionStart, editor.selectionEnd, editor.selectionDirection])
          .toEqual(['keep this draft', 3, 7, 'backward']);
        expect(bridge.invoke.mock.calls.some(([name]) => /send|aside|clipboard|steer/.test(name))).toBe(false);
      } finally {
        document.getSelection()?.removeAllRanges();
        if (original) Object.defineProperty(document, 'elementsFromPoint', original);
        else Reflect.deleteProperty(document, 'elementsFromPoint');
      }
    });
  },
);

it('keeps the original editor selection and yields to a later editor, selection, or permission', async () => {
  await visibleFind(false, async (scroller, flush) => {
    await type('.composer-input', 'Keep selected text');
    const editor = get('.composer-input') as HTMLTextAreaElement;
    const select = () => act(() => { editor.focus(); editor.setSelectionRange(3, 10, 'backward'); });
    const dismiss = async (from: HTMLElement) => {
      act(() => from.focus());
      await key('f', { code: 'KeyF', ctrlKey: true }, from);
      await type('.find-input', 'is a hit');
      flush();
      expect(get('[data-find-status]').textContent).toBe('1 of 1');
      await click('.find-close');
    };
    select();
    await dismiss(editor);
    flush();
    expect(document.activeElement).toBe(editor);
    await dismiss(scroller);
    select();
    flush();
    expect(document.activeElement).toBe(editor);
    expect([editor.value, editor.selectionStart, editor.selectionEnd, editor.selectionDirection])
      .toEqual(['Keep selected text', 3, 10, 'backward']);
    await dismiss(scroller);
    const selection = document.getSelection()!;
    selection.selectAllChildren(get('.turn-response strong'));
    flush();
    expect(selection.toString()).toBe('a hit');
    expect(get('[data-find-focus]')).toBeNull();
    selection.removeAllRanges();
    await dismiss(scroller);
    const permission = { id: 'next', action: 'read' as const, target: 'note.txt', session_id: SESSION_ID };
    await act(async () => bridge.agent?.({ payload: { type: 'permission_requested', request: permission } }));
    flush();
    expect(get('[role=alertdialog] .permission-target')?.textContent).toBe('note.txt');
    expect(get('[data-find-focus]')).toBeNull();
  });
});

async function manyPreviews(worker = false) {
  const text = Array.from({ length: 23 }, (_, index) => 'match ' + (index + 1)).join('\n');
  await mount({ findPreviews: true, reduceMotion: 'on' }, { text, worker });
  await key('f', { code: 'KeyF', ctrlKey: true });
  await type('.find-input', 'match');
  const input = get('.find-input');
  const verify = (at: number) => {
    const active = get('.find-previews [aria-selected=true]');
    expect(input.getAttribute('aria-activedescendant')).toBe(active.id);
    expect(active.getAttribute('aria-posinset')).toBe(String(at));
    expect(active.getAttribute('aria-setsize')).toBe('23');
    expect(container.querySelectorAll('.find-previews [role=option]')).toHaveLength(7);
    expect(document.activeElement).toBe(input);
    expect(get('[data-find-status]').textContent).toBe('1 of 23');
  };
  return { verify, input };
}

it.each([false, true])('browses the whole session by keyboard before jumping (worker %s)', async worker => {
  const { input, verify } = await manyPreviews(worker);
  const scroll = get('.workbench-scroll');
  scroll.scrollTop = 152;
  for (const init of [{ isComposing: true }, { keyCode: 229 }, { shiftKey: true }, { altKey: true },
    { metaKey: true }, { ctrlKey: true }]) {
    for (const name of ['ArrowDown', 'ArrowLeft', 'PageDown', 'End', 'Backspace']) {
      const event = new KeyboardEvent('keydown', { ...init, key: name, bubbles: true, cancelable: true });
      act(() => { input.dispatchEvent(event); });
      expect(event.defaultPrevented).toBe(false);
    }
    expect(get('.find-previews')).toBeNull();
  }
  for (const [action, at] of [
    ['ArrowUp', 23], ['ArrowDown', 1], ['PageDown', 8], ['ArrowUp', 7], ['PageDown', 14],
    ['PageDown', 21], ['PageDown', 23], ['PageDown', 1], ['PageUp', 23], ['PageUp', 16],
  ] as const) {
    await key(action, {}, input);
    verify(at);
  }
  expect(scroll.scrollTop).toBe(152);
  await key('Enter', { isComposing: true }, input);
  verify(16);
  await key('Enter', {}, input);
  expect(get('.find-previews')).toBeNull();
  expect(get('[data-find-status]').textContent).toBe('16 of 23');
  expect(document.activeElement).toBe(input);
});

it('pages with the pointer and keeps the query ready for typing after stepping', async () => {
  const { input, verify } = await manyPreviews();
  await click('.find-preview-trigger');
  verify(1);
  for (const [label, at] of [
    ['Next preview page', 8], ['Last preview', 23], ['Previous preview page', 16], ['First preview', 1],
  ] as const) {
    await click('[aria-label="' + label + '"]');
    verify(at);
  }
  await click('[aria-label="Last preview"]');
  await click('.find-previews [aria-posinset="20"]');
  expect(get('[data-find-status]').textContent).toBe('20 of 23');
  for (const [label, at] of [['Next match', 21], ['Previous match', 20]] as const) {
    const button = get('[aria-label="' + label + '"]');
    const down = new MouseEvent('mousedown', { bubbles: true, cancelable: true });
    button.dispatchEvent(down);
    expect(down.defaultPrevented).toBe(true);
    await act(async () => button.click());
    expect(document.activeElement).toBe(input);
    expect(get('[data-find-status]').textContent).toBe(at + ' of 23');
  }
  // A keyboard user who explicitly tabs to the button keeps that focus.
  const next = get('[aria-label="Next match"]');
  act(() => next.focus());
  await act(async () => next.click());
  expect(document.activeElement).toBe(next);
});

it('drops a paged click if the text changes during the same event task', async () => {
  const { input, verify } = await manyPreviews();
  await key('PageDown', {}, input);
  verify(8);
  const old = get('.find-previews [aria-selected=true]');
  const flush = holdFocusFrames();
  await act(async () => {
    get('.turn-bubble-text').setAttribute('hidden', '');
    old.click();
  });
  expect(get('[data-find-status]').textContent).toBe('1 of 23');
  flush();
  expect(get('[data-find-status]').textContent).toBe('No matches');
  expect(get('.find-previews')).toBeNull();
});

it('does not commit a stale cursor after a refresh and closes its pages before a new query', async () => {
  const { input, verify } = await manyPreviews();
  await key('PageDown', {}, input);
  verify(8);
  const flush = holdFocusFrames();
  act(() => { window.dispatchEvent(new Event('resize')); });
  flush();
  await key('Enter', {}, input);
  expect(get('[data-find-status]').textContent).toBe('1 of 23');
  expect(get('.find-previews')).toBeNull();
  await key('ArrowUp', {}, input);
  verify(23);
  await key('Escape', {}, input);
  expect(document.activeElement).toBe(input);
  expect(get('.find-previews')).toBeNull();
  await key('ArrowUp', {}, input);
  await type('.find-input', 'match 15');
  expect(get('[data-find-status]').textContent).toBe('1 of 1');
  expect(get('.find-previews')).toBeNull();
  expect(input.hasAttribute('aria-activedescendant')).toBe(false);
});

it('keeps fixed Find shortcuts and Shift+Enter independent of preview browsing', async () => {
  const { input, verify } = await manyPreviews();
  for (const [name, init, target] of [
    ['g', { ctrlKey: true, code: 'KeyG' }, 2],
    ['Enter', { shiftKey: true }, 1],
    ['g', { ctrlKey: true, code: 'KeyG', shiftKey: true }, 23],
  ] as const) {
    await key('PageDown', {}, input);
    if (target === 2) verify(8);
    await key(name, init, input);
    expect(get('.find-previews')).toBeNull();
    expect(get('[data-find-status]').textContent).toBe(target + ' of 23');
    expect(document.activeElement).toBe(input);
  }
  expect(bridge.invoke.mock.calls.some(([name]) => name === 'cancel_turn')).toBe(false);
});
