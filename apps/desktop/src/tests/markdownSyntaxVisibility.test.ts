// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { MarkdownView } from '../components/MarkdownView';
import { createTranscriptScanner } from '../lib/findDom';
import { APPEARANCE_CHANGE_EVENT } from '../lib/preferences';

const colors = vi.hoisted(() => ({
  ready: new Set<string>(),
  pending: new Map<string, () => void>(),
  load: vi.fn<(language: string) => Promise<boolean>>(),
  paint: vi.fn<(text: string) => string>(),
  copy: vi.fn(async (_text: string) => true),
}));

vi.mock('../lib/clipboard', () => ({ copyToClipboard: colors.copy }));
vi.mock('../lib/highlight', async (original) => {
  const source = await original<typeof import('../lib/highlight')>();
  return {
    ...source, ensureHighlighter: colors.load, highlightCode: colors.paint,
    isHighlighterReady: (language: string) => colors.ready.has(source.bundledLanguage(language) ?? ''),
  };
});

class Visibility {
  targets = new Set<Element>();
  constructor(readonly notify: (entries: Partial<IntersectionObserverEntry>[]) => void,
    readonly options: IntersectionObserverInit) { observers.add(this); }
  observe(el: Element) { this.targets.add(el); }
  unobserve(el: Element) { this.targets.delete(el); }
  disconnect() { this.targets.clear(); observers.delete(this); }
  event(el: Element, isIntersecting = true) { this.notify([{ target: el, isIntersecting }]); }
}
const observers = new Set<Visibility>();
const observer = (el: Element) => [...observers].find(item => item.targets.has(el))!;
const enter = (el: Element) => act(async () => { observer(el).event(el); });
const loaded = (language: string) => act(async () => { colors.pending.get(language)!(); });
const source = '~~~ts\nconst chosen = 1;\n~~~';
const host = document.createElement('div');
const open = vi.fn();
let root: Root;
const show = (text = source, sessionId = 'chat', findMessageId?: string) => act(async () => {
  root.render(createElement(StrictMode, {}, createElement(MarkdownView, {
    text, findMessageId, mermaid: 'closed', uiPreviews: true,
    navigation: { workspace: '/work', sessionId, open },
  })));
});
const pre = (index = 0) => host.querySelectorAll('pre')[index];

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('IntersectionObserver', Visibility);
  colors.ready.clear();
  colors.pending.clear();
  colors.copy.mockClear();
  colors.load.mockReset().mockImplementation(lang => new Promise(resolve => {
    colors.pending.set(lang, () => { colors.ready.add(lang); resolve(true); });
  }));
  colors.paint.mockReset().mockImplementation(code => '<pre class="shiki"><code>' + code + '</code></pre>');
  host.className = 'workbench-scroll turn-feed';
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  document.getSelection()!.removeAllRanges();
  host.remove();
  vi.unstubAllGlobals();
  expect(observers.size).toBe(0);
});

it('keeps distant code searchable and loads only the approaching language even with warm grammars', async () => {
  colors.ready.add('python');
  await show(source + '\n\n~~~python\nprint(2)\n~~~');
  const visible = observer(pre());
  expect(visible.options).toMatchObject({ root: host, rootMargin: '400px 0px' });
  expect(visible).toBe(observer(pre(1)));
  visible.event(pre(), false);
  expect(colors.load).not.toHaveBeenCalled();
  expect(colors.paint).not.toHaveBeenCalled();
  const find = createTranscriptScanner('const chosen');
  const hits = () => find(host, host, 0, true);
  const before = hits().previews;
  expect(before).toHaveLength(1);
  await enter(pre());
  await enter(pre());
  expect(colors.load.mock.calls).toEqual([['typescript']]);
  await loaded('typescript');
  expect(pre().className).toBe('shiki');
  expect(pre(1).className).toBe('md-code-plain');
  expect(hits().previews).toEqual(before);
  await enter(pre(1));
  expect(pre(1).className).toBe('shiki');
  expect(colors.load).toHaveBeenCalledTimes(1);
  expect(hits().previews).toEqual(before);
  expect(observers.size).toBe(0);
});

it('skips oversized and unsupported fences and never observes more than the inline budget', async () => {
  const large = '~~~ts\n' + 'x'.repeat(2001) + '\n~~~';
  await show([large, '~~~unknown\nx\n~~~', ...Array<string>(16).fill(source), large].join('\n\n'));
  expect(observer(pre())).toBeUndefined();
  expect(observer(pre(1))).toBeUndefined();
  const visible = observer(pre(2));
  expect(visible.targets.size).toBe(16);
  expect(observer(pre(18))).toBeUndefined();
  await enter(pre(17));
  await loaded('typescript');
  expect(host.querySelectorAll('pre.shiki')).toHaveLength(16);
  expect(pre().className).toBe('md-code-plain');
  expect(pre(18).className).toBe('md-code-plain');
});

it('keeps plain code copy, keyboard focus and reverse selection until the interaction completes', async () => {
  await show();
  const copy = host.querySelector<HTMLButtonElement>('[data-code-copy]')!;
  const before = pre();
  const text = before.querySelector('code')!.firstChild!;
  copy.focus();
  await enter(before);
  await act(async () => { copy.click(); });
  expect(colors.copy).toHaveBeenCalledWith('const chosen = 1;', expect.any(Function), expect.any(HTMLElement), { exact: true });
  await loaded('typescript');
  expect(document.activeElement).toBe(copy);
  expect(pre()).toBe(before);
  const selection = document.getSelection()!;
  selection.setBaseAndExtent(text, 12, text, 6);
  copy.blur();
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 1)); });
  expect(selection.toString()).toBe('chosen');
  expect(selection.focusNode).toBe(text);
  expect(selection.anchorOffset).toBe(12);
  expect(colors.paint).not.toHaveBeenCalled();
  await act(async () => {
    selection.removeAllRanges();
    document.dispatchEvent(new Event('selectionchange'));
  });
  expect(pre().className).toBe('shiki');
  expect(pre().textContent).toBe('const chosen = 1;');
});

function pointer(type: string, target: EventTarget = pre()) {
  const event = new MouseEvent(type, { bubbles: true, button: 0 });
  Object.defineProperties(event, { pointerId: { value: 7 }, isPrimary: { value: true } });
  act(() => { target.dispatchEvent(event); });
}

it.each([false, true])('leaves the pressed caret in place until a later selection clears (reverse %s)', async reverse => {
  await show();
  const before = pre();
  const text = before.querySelector('code')!.firstChild!;
  await enter(before);
  const selection = document.getSelection()!;
  pointer('pointerdown');
  selection.collapse(text, reverse ? 12 : 6);
  await loaded('typescript');
  await show(source, 'chat', 'find');
  await act(async () => { window.dispatchEvent(new Event(APPEARANCE_CHANGE_EVENT)); });
  expect(pre()).toBe(before);
  expect(colors.paint).not.toHaveBeenCalled();
  selection.extend(text, reverse ? 6 : 12);
  pointer('pointerup', window);
  expect(selection.toString()).toBe('chosen');
  expect(selection.anchorNode).toBe(text);
  expect(selection.anchorOffset).toBe(reverse ? 12 : 6);
  expect(pre()).toBe(before);
  await act(async () => { host.querySelector<HTMLButtonElement>('[data-code-copy]')!.click(); });
  expect(colors.copy).toHaveBeenCalledWith('const chosen = 1;', expect.any(Function), expect.any(HTMLElement), { exact: true });
  expect(pre()).toBe(before);
  await act(async () => {
    selection.removeAllRanges();
    document.dispatchEvent(new Event('selectionchange'));
  });
  expect(pre().className).toBe('shiki');
  expect(pre().textContent).toBe('const chosen = 1;');
});

it('never paints a new reply with the same text from a previous pending pointer release', async () => {
  await show();
  await enter(pre());
  pointer('pointerdown');
  await loaded('typescript');
  expect(colors.paint).not.toHaveBeenCalled();
  await show(source, 'another-chat');
  pointer('pointerup', window);
  expect(colors.paint).not.toHaveBeenCalled();
  expect(pre().className).toBe('md-code-plain');
  await enter(pre());
  expect(pre().className).toBe('shiki');
});

it('rejects a delayed notification and completion for a previous reply, even with equal text', async () => {
  await show();
  const old = pre();
  const first = observer(old);
  await enter(old);
  await show(source, 'other');
  await loaded('typescript');
  await act(async () => { first.event(old); });
  expect(pre().className).toBe('md-code-plain');
  expect(colors.paint).not.toHaveBeenCalled();
  await enter(pre());
  expect(pre().className).toBe('shiki');
  await show(source.replace('chosen', 'different'), 'other');
  expect(pre().className).toBe('md-code-plain');
  expect(pre().textContent).toBe('const different = 1;');
  await enter(pre());
  expect(pre().className).toBe('shiki');
  expect(pre().textContent).toBe('const different = 1;');
});

it('does not unpaint seen snippets on Find or activate unseen ones on a palette change', async () => {
  colors.ready.add('typescript');
  await show();
  await act(async () => { window.dispatchEvent(new Event(APPEARANCE_CHANGE_EVENT)); });
  expect(colors.paint).not.toHaveBeenCalled();
  await enter(pre());
  const painted = pre();
  await show(source, 'chat', 'hit');
  expect(pre()).toBe(painted);
  await show();
  expect(pre()).toBe(painted);
  expect(pre().className).toBe('shiki');
});

it.each(['missing', 'unavailable'])('retains the eager fallback when the observer is %s', async mode => {
  vi.stubGlobal('IntersectionObserver', mode === 'missing' ? undefined : class {
    constructor() { throw new Error('unavailable'); }
  });
  colors.ready.add('typescript');
  await show();
  expect(pre().className).toBe('shiki');
  expect(pre().textContent).toBe('const chosen = 1;');
});
