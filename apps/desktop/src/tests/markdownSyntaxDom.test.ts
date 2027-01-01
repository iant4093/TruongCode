// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { MarkdownView } from '../components/MarkdownView';
import { ensureHighlighter } from '../lib/highlight';
import { indexMarkdown } from '../lib/markdownFind';
import { searchFile } from '../lib/fileSearch';
import { selectedMarkdown } from '../lib/markdownQuote';
import { APPEARANCE_CHANGE_EVENT } from '../lib/preferences';

const grammar = vi.hoisted(() => {
  let finish!: () => void;
  const wait = new Promise<void>((resolve) => { finish = resolve; });
  return { finish, wait, delayed: vi.fn(), skipped: vi.fn() };
});
vi.mock('@shikijs/langs/go', async (original) => {
  grammar.delayed();
  await grammar.wait;
  return original<typeof import('@shikijs/langs/go')>();
});
vi.mock('@shikijs/langs/python', async (original) => {
  grammar.skipped();
  return original<typeof import('@shikijs/langs/python')>();
});
const copy = vi.hoisted(() => vi.fn(async (_code: string) => true));
vi.mock('../lib/clipboard', () => ({ copyToClipboard: copy }));

const fence = (body: string, lang = 'rust') => '~~~' + lang + '\n' + body + '\n~~~';
const lines = Array.from({ length: 224 }, (_, i) =>
  i === 61 ? '\tlet literal = "<script> & 🦀";   ' : 'fn check_' + i + '() { let n = ' + i + '; }',
).join('\n');
const ranges = new Map<string, Set<StaticRange>>();
const frames = new Map<number, FrameRequestCallback>();
let host: HTMLDivElement;
let root: Root;
let frame = 0;
let show: (intersecting: Element[], hidden?: Element[]) => void;
let release: ReturnType<typeof vi.fn>;
const cards = () => host.querySelectorAll<HTMLElement>('.md-code');
const pages = () => host.querySelectorAll<HTMLElement>('.md-code-page');
const allRanges = () => Array.from(ranges.values()).flatMap((value) => [...value]);
const render = (text: string) => act(async () => {
  root.render(createElement(StrictMode, {}, createElement(MarkdownView, { text })));
});
const settle = () => act(async () => { await vi.dynamicImportSettled(); });
const repaint = () => act(async () => { window.dispatchEvent(new Event(APPEARANCE_CHANGE_EVENT)); });

function flush() {
  for (let limit = 0; frames.size && limit < 128; limit++) {
    for (const [id, callback] of [...frames]) {
      frames.delete(id);
      callback(performance.now());
    }
  }
  expect(frames.size).toBe(0);
}

function supportHighlights() {
  vi.stubGlobal('CSS', { highlights: ranges });
  vi.stubGlobal('Highlight', class extends Set<StaticRange> {
    constructor(...parts: StaticRange[]) { super(parts); }
  });
  vi.stubGlobal('CSSStyleSheet', class {
    rules = '';
    replaceSync(css: string) { this.rules = css; }
  });
  Object.defineProperty(document, 'adoptedStyleSheets', { value: [], writable: true, configurable: true });
  vi.stubGlobal('IntersectionObserver', class {
    disconnect = vi.fn();
    observe() {}
    constructor(notify: (entries: Partial<IntersectionObserverEntry>[]) => void) {
      release = this.disconnect;
      show = (intersecting, hidden = []) => notify([
        ...intersecting.map((target) => ({ target, isIntersecting: true })),
        ...hidden.map((target) => ({ target, isIntersecting: false })),
      ]);
    }
  });
  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => {
    frames.set(++frame, callback);
    return frame;
  });
  vi.stubGlobal('cancelAnimationFrame', (id: number) => frames.delete(id));
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  copy.mockClear();
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => {
  document.getSelection()?.removeAllRanges();
  act(() => root.unmount());
  host.remove();
  delete document.documentElement.dataset.resolvedScheme;
  Reflect.deleteProperty(document, 'adoptedStyleSheets');
  frames.clear();
  ranges.clear();
  vi.unstubAllGlobals();
});

it('retires delayed code copies and resets only the active feedback timer on a fresh attempt', async () => {
  const code = 'const tea = "茶 🍵 e\u0301";';
  await render(fence(code, 'text'));
  const button = cards()[0].querySelector<HTMLButtonElement>('[data-code-copy]')!;
  const click = () => act(async () => button.click());
  let finish!: (ok: boolean) => void;
  copy.mockImplementationOnce(() => new Promise<boolean>(resolve => { finish = resolve; }));
  await click();
  expect(copy).toHaveBeenCalledExactlyOnceWith(code, expect.any(Function), button, { exact: true });
  vi.useFakeTimers();
  try {
    await click();
    await act(async () => finish(false));
    expect(button.textContent).toBe('Copied');
    vi.advanceTimersByTime(1000);
    copy.mockResolvedValueOnce(false);
    await click();
    vi.advanceTimersByTime(700);
    expect(button.textContent).toBe('Copy failed');
    vi.advanceTimersByTime(900);
    expect(button.textContent).toBe('Copy');
    expect(button.dataset.copied).toBeUndefined();
  } finally {
    vi.useRealTimers();
  }
});

it('rejects feedback on a replaced code block, including an identical return', async () => {
  const text = fence('α 🙂', 'text');
  await render(text);
  const button = () => cards()[0].querySelector<HTMLButtonElement>('[data-code-copy]')!;
  let finish!: (ok: boolean) => void;
  copy.mockImplementationOnce(() => new Promise<boolean>(resolve => { finish = resolve; }));
  await act(async () => button().click());
  await render(fence('replacement', 'text'));
  await render(text);
  await act(async () => finish(true));
  expect(button().textContent).toBe('Copy');
  expect(button().dataset.copied).toBeUndefined();
  await act(async () => button().click());
  expect(button().textContent).toBe('Copied');
});

it('skips the grammar for enormous and minified blocks, keeps escape and copy, then colors ordinary code', async () => {
  const huge = lines.repeat(20);
  const minified = '<img src=bad onerror=attack()>'.repeat(100);
  await render([fence(huge, 'python'), fence(minified, 'python'), fence('let next = 42;')].join('\n\n'));
  await settle();
  expect(grammar.skipped).not.toHaveBeenCalled();
  expect(host.querySelector('script,img')).toBeNull();
  expect(cards()[0].querySelector('.md-code-plain code')?.textContent).toBe(huge);
  expect(cards()[1].querySelector('.md-code-plain code')?.textContent).toBe(minified);
  expect(cards()[2].querySelector('.shiki code')?.textContent).toBe('let next = 42;');
  await act(async () => cards()[0].querySelector<HTMLButtonElement>('[data-code-copy]')!.click());
  expect(copy).toHaveBeenCalledExactlyOnceWith(huge, expect.any(Function), expect.any(HTMLElement), { exact: true });
});

it('keeps every blank, space and line in selectable text when range overlays are unavailable', async () => {
  const value = '\n' + lines + '\n\n' + lines + '\n';
  await render(fence(value, 'python'));
  await settle();
  expect(pages().length).toBeGreaterThan(16);
  expect(host.querySelector('code')?.textContent).toBe(value);
  expect(grammar.skipped).not.toHaveBeenCalled();
  expect(host.querySelector('script')).toBeNull();
  const index = indexMarkdown(host);
  expect(index.lines).toEqual([value]);
  expect(index.partial).toBe(false);
  const hit = searchFile(index.lines, '<script> & 🦀').at(0)!;
  expect(index.range(hit)?.toString()).toBe('<script> & 🦀');
});

it('colors only visible ranges without invalidating existing selection, quote, Find, wrap or Copy', async () => {
  supportHighlights();
  await ensureHighlighter('rust');
  await render(fence(lines));
  await settle();
  const cardsBefore = cards();
  const controls = cardsBefore[0].querySelectorAll('button');
  const parts = pages();
  const start = parts[3].firstChild!;
  const end = parts[4].firstChild!;
  const nodes = () => {
    const text: Text[] = [];
    for (const page of [parts[3], parts[4]]) {
      const walk = document.createTreeWalker(page, NodeFilter.SHOW_TEXT);
      for (let next = walk.nextNode(); next; next = walk.nextNode()) text.push(next as Text);
    }
    return text;
  };
  const original = nodes();
  expect(parts[3].querySelector('.md-code-indent')?.textContent).toBe(lines.split('\n')[61]);
  expect(parts[4].childNodes).toHaveLength(1);
  const selection = document.getSelection()!;
  selection.setBaseAndExtent(end, 18, start, 4);
  const selected = selection.toString();
  expect(selected).toContain('<script> & 🦀');
  const index = indexMarkdown(host);
  const hit = searchFile(index.lines, 'check_64').at(0)!;
  expect(allRanges()).toHaveLength(0);
  show([parts[3], parts[4]]);
  flush();
  expect(allRanges().length).toBeGreaterThan(0);
  const tokens = allRanges().map((range) => {
    expect(original.includes(range.startContainer as Text)).toBe(true);
    expect(original.includes(range.endContainer as Text)).toBe(true);
    const live = document.createRange();
    live.setStart(range.startContainer, range.startOffset);
    live.setEnd(range.endContainer, range.endOffset);
    return live.toString();
  });
  expect(tokens).toContain('check_64');
  expect(tokens.join('')).toContain('<script> & 🦀');
  expect(allRanges().some((r) => r.startContainer === start)).toBe(true);
  expect(allRanges().some((r) => r.startContainer === end)).toBe(true);
  const [style] = document.adoptedStyleSheets;
  expect((style as unknown as { rules: string }).rules).toMatch(/^(::highlight\(tc-code-\d+-[0-9a-f]+\)\{color:#[0-9a-f]{6,8}\})+$/i);
  show([parts[10]], [parts[3], parts[4]]);
  flush();
  expect(allRanges().length).toBeGreaterThan(0);
  expect(allRanges().every((range) => range.startContainer === parts[10].firstChild)).toBe(true);
  expect(selection.anchorNode).toBe(end);
  expect(selection.focusNode).toBe(start);
  expect(selection.toString()).toBe(selected);
  expect(selectedMarkdown(host)?.text).toContain('<script> & 🦀');
  expect(nodes().length).toBe(original.length);
  expect(nodes().every((node, index) => node === original[index])).toBe(true);
  expect(index.range(hit)?.toString()).toBe('check_64');
  expect(cards()[0]).toBe(cardsBefore[0]);
  expect(cards()[0].querySelector('[data-code-wrap]')).toBe(controls[0]);
  await act(async () => controls[1].click());
  expect(copy).toHaveBeenCalledExactlyOnceWith(lines, expect.any(Function), expect.any(HTMLElement), { exact: true });
  document.documentElement.dataset.resolvedScheme = 'light';
  await repaint();
  await settle();
  show([parts[10]]);
  await settle();
  flush();
  expect(allRanges().length).toBeGreaterThan(0);
  expect(document.adoptedStyleSheets[0]).not.toBe(style);
  expect(selection.toString()).toBe(selected);
  expect(selection.focusNode).toBe(start);
  show([], [parts[10]]);
  flush();
  expect(allRanges()).toHaveLength(0);
  expect(document.adoptedStyleSheets).toHaveLength(0);
});

it('retires observers, queued frames and owned styles on replacement, even after late observations', async () => {
  supportHighlights();
  await ensureHighlighter('rust');
  await render(fence(lines));
  await settle();
  const late = show;
  const old = pages()[0];
  late([old]);
  flush();
  expect(ranges.size).toBeGreaterThan(0);
  const foreign = new Set<StaticRange>();
  ranges.set('another-view', foreign);
  late([pages()[1]]);
  expect(frames.size).toBe(1);
  await render('A different turn.');
  late([old]);
  expect(release).toHaveBeenCalledOnce();
  expect(frames.size).toBe(0);
  expect([...ranges]).toEqual([['another-view', foreign]]);
  expect(document.adoptedStyleSheets).toHaveLength(0);
  expect(host.textContent).toContain('A different turn.');
});

it('waits for both focus and selection before replacing mixed code on a late grammar or palette load', async () => {
  supportHighlights();
  await ensureHighlighter('rust');
  try {
    await render([fence('package main', 'go'), fence(lines)].join('\n\n'));
    await vi.waitFor(() => expect(grammar.delayed).toHaveBeenCalledOnce());
    const selection = document.getSelection()!;
    const node = pages()[1].firstChild!;
    const button = cards()[1].querySelector<HTMLButtonElement>('[data-code-copy]')!;
    button.focus();
    selection.setBaseAndExtent(node, 12, node, 1);
    const selected = selection.toString();
    grammar.finish();
    await settle();
    expect(document.activeElement).toBe(button);
    expect(selection.toString()).toBe(selected);
    expect(host.querySelector('.shiki')).toBeNull();
    document.documentElement.dataset.resolvedScheme = 'light';
    await repaint();
    await settle();
    selection.removeAllRanges();
    document.dispatchEvent(new Event('selectionchange'));
    expect(document.activeElement).toBe(button);
    expect(node.isConnected).toBe(true);
    await act(async () => {
      button.blur();
      await new Promise((resolve) => window.setTimeout(resolve, 0));
    });
    await settle();
    expect(host.querySelector('.shiki.github-light-high-contrast code')?.textContent).toBe('package main');
    expect(cards()[1].querySelector('code')?.textContent).toBe(lines);
  } finally {
    grammar.finish();
  }
});

it('keeps exactly the authored final blank lines for both delimiters and keeps unfinished code intact', async () => {
  const samples = ['', 'some code', 'a\n', 'a\n\n', ' \n', 'a\n \t', '\n\n'];
  for (const delimiter of ['~~~', '```']) {
    await render(samples.map((body) => delimiter + 'text\n' + body + '\n' + delimiter).join('\n\n'));
    expect([...host.querySelectorAll('pre code')].map((node) => node.textContent)).toEqual(samples);
    await render(delimiter + 'text\npartial\n\n');
    expect(host.querySelector('code')?.textContent).toBe('partial\n\n');
    expect(host.querySelector('[data-code-wrap]')).toBeNull();
  }
});

it('does not keep a pending grammar alive for an owner that never becomes visible', async () => {
  supportHighlights();
  await render(fence(lines, 'python'));
  await settle();
  const old = pages()[1];
  show([], [old]);
  flush();
  expect(grammar.skipped).not.toHaveBeenCalled();
  expect(document.adoptedStyleSheets).toHaveLength(0);
  await render('Replaced before scrolling.');
  show([old]);
  await settle();
  expect(grammar.skipped).not.toHaveBeenCalled();
  expect(allRanges()).toHaveLength(0);
});

it('caps dense visible highlights and degrades safely when a host rejects generated styles', async () => {
  supportHighlights();
  await ensureHighlighter('rust');
  const dense = Array.from({ length: 64 }, () => 'let a = [' + '1,'.repeat(192) + '];').join('\n');
  await render(fence(dense));
  await settle();
  show([...pages()]);
  flush();
  expect(allRanges().length).toBeLessThanOrEqual(768);
  expect(host.querySelector('code')?.textContent).toBe(dense);
  await render(fence(lines));
  await settle();
  vi.spyOn(CSSStyleSheet.prototype, 'replaceSync').mockImplementation(() => { throw new Error('Unavailable'); });
  show([pages()[0]]);
  flush();
  expect(release).toHaveBeenCalledOnce();
  expect(allRanges()).toHaveLength(0);
  expect(host.querySelector('code')?.textContent).toBe(lines);
});

it('keeps another mounted view’s ranges when identical code in the first view is retired', async () => {
  supportHighlights();
  await ensureHighlighter('rust');
  await render(fence(lines));
  await settle();
  show([pages()[0]]);
  flush();
  const firstKeys = [...ranges.keys()];
  expect(firstKeys.length).toBeGreaterThan(0);
  const other = document.createElement('div');
  document.body.append(other);
  const otherRoot = createRoot(other);
  try {
    await act(async () => otherRoot.render(createElement(MarkdownView, { text: fence(lines) })));
    await settle();
    show([other.querySelector('.md-code-page')!]);
    flush();
    expect(document.adoptedStyleSheets).toHaveLength(2);
    expect(allRanges().some((range) => other.contains(range.startContainer))).toBe(true);
    await render('Done');
    expect(firstKeys.some((key) => ranges.has(key))).toBe(false);
    expect(allRanges().length).toBeGreaterThan(0);
    expect(allRanges().every((range) => other.contains(range.startContainer))).toBe(true);
    expect(document.adoptedStyleSheets).toHaveLength(1);
  } finally {
    act(() => otherRoot.unmount());
    other.remove();
  }
  expect(ranges.size).toBe(0);
  expect(document.adoptedStyleSheets).toHaveLength(0);
});
