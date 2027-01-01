// @vitest-environment jsdom
import { act, createElement, createRef } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { FindBar } from '../components/FindBar';
import { findAnchor, findHitPosition } from '../lib/findAnchor';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const view = new DOMRect(0, 50, 300, 100);
const line = (top: number, height = 18) => new DOMRect(40, top, 65, height);
function rects(...parts: DOMRect[]): DOMRectList {
  return Object.assign(parts, { item: (index: number) => parts[index] ?? null });
}

it('reveals a hit clipped at either edge instead of accepting a sliver of a line as visible', () => {
  for (const top of [34, 44, 133, 147]) {
    const measure = () => findHitPosition(rects(line(top)), view);
    expect(findAnchor(1, measure)).toEqual({ index: 0, visible: false });
  }
  expect(findHitPosition(rects(line(49.75)), view)).toBe('visible');
  expect(findHitPosition(rects(line(132.25)), view)).toBe('visible');
  expect(findHitPosition(rects(line(30, 160)), view)).toBe('visible');
});

it('prefers a readable fragment or another visible hit when the search bar covers part of a line', () => {
  const bar = new DOMRect(100, 4, 196, 56);
  const measure = (index: number) => findHitPosition(rects(line(index ? 75 : 52)), view, undefined, bar);
  expect(findAnchor(1, measure)).toEqual({ index: 0, visible: false });
  expect(findAnchor(2, measure, 0)).toEqual({ index: 1, visible: true });
  expect(findHitPosition(rects(line(52), line(74)), view, undefined, bar)).toBe('visible');
  expect(findHitPosition(rects(line(52)), view, new DOMRect(0, 50, 90, 100), bar)).toBe('visible');
});

async function workbenchStyles() {
  const { readFileSync } = await import('node:fs' as string) as { readFileSync(path: string, encoding: 'utf8'): string };
  const { resolve } = await import('node:path' as string) as { resolve(...parts: string[]): string };
  return readFileSync(resolve(expect.getState().testPath!, '../../styles/workbench.css'), 'utf8');
}

it('keeps Jump at the trailing edge on short screens and out of the Find input at high zoom', async () => {
  // jsdom does not measure containers. Apply the real size overrides for
  // the chat area left by a sidebar at 100% and 120% in a 352×384 window.
  const css = await workbenchStyles();
  const style = document.createElement('style');
  const rules = [...css.matchAll(/^@container workbench-shell ([^{]+) \{([\s\S]*?)^\}/gm)];
  function resize(width: number, height: number) {
    style.textContent = rules.filter(([, query, body]) => {
      const caps = [...query.matchAll(/max-(width|height): (\d+)px/g)]
        .map(([, axis, bound]) => (axis === 'width' ? width : height) <= Number(bound));
      return caps.length && /jump-latest|composer-staged|session-panel-header/.test(body) &&
        (query.includes(' or ') ? caps.some(Boolean) : caps.every(Boolean));
    }).map(([, , body]) => body).join('\n');
  }
  const shell = document.createElement('div');
  shell.className = 'workbench-shell';
  shell.innerHTML = '<header class="session-panel-header"></header>' +
    '<div class="workbench-scroll-wrap"><div class="workbench-scroll"></div><button class="jump-latest"></button></div>' +
    '<section class="composer-stage"><div class="composer-dock"><div class="composer-card">' +
    '<div class="composer-staged"><div class="composer-attachments"></div></div><textarea class="composer-input"></textarea>' +
    '<div class="composer-toolbar"><button class="composer-plus"></button><div class="composer-actions">' +
    '<button class="composer-stop"></button></div></div></div></div></section>';
  document.head.append(style);
  document.body.append(shell);
  const node = (selector: string) => shell.querySelector<HTMLElement>(selector)!;
  const computed = (selector: string) => getComputedStyle(node(selector));
  try {
    resize(162, 296);
    expect(computed('.jump-latest').width).toBe('26px');
    expect(computed('.jump-latest').insetInlineEnd).toBe('4px');
    expect(computed('.session-panel-header').minHeight).toBe('34px');
    expect(computed('.composer-staged').minHeight).toBe('28px');
    resize(104, 233);
    const wrap = node('.workbench-scroll-wrap');
    wrap.dataset.sessionFind = 'true';
    wrap.insertAdjacentHTML('afterbegin', '<div class="session-find-bar"><input class="find-input"></div>');
    expect(computed('.session-find-bar').width).toBe('100%');
    expect(computed('.jump-latest').width).toBe('24px');
    expect(computed('.find-input').width).toBe('calc(100% - 28px)');
    expect(computed('.composer-stop').height).toBe('24px');
    expect(computed('.composer-input').maxHeight).toBe('27px');
    for (const height of [380, 381, 520]) {
      resize(184, height);
      expect(computed('.session-find-bar').width).toBe('100%');
      expect(computed('.find-input').width).toBe('calc(100% - 28px)');
      expect(computed('.jump-latest').insetInlineEnd).toBe('3px');
      expect(computed('.composer-stop').height).not.toBe('24px');
      expect(computed('.composer-input').maxHeight).not.toBe('27px');
    }
    resize(185, 520);
    expect(computed('.session-find-bar').width).not.toBe('100%');
    expect(computed('.jump-latest').width).toBe('30px');
    expect(computed('.jump-latest').insetInlineEnd).not.toBe('4px');
    resize(305, 520);
    expect(computed('.jump-latest').width).toBe('30px');
    expect(computed('.jump-latest').insetInlineEnd).not.toBe('4px');
    node('.session-find-bar').remove();
    delete wrap.dataset.sessionFind;
    resize(104, 233);
    expect(computed('.composer-input').maxHeight).toBe('48px');
    resize(104, 480);
    expect(computed('.jump-latest').width).toBe('26px');
    shell.insertAdjacentHTML('beforeend', '<section class="new-thread-stage">' +
      '<div class="session-find-bar"><input class="find-input"></div></section>');
    expect(computed('.new-thread-stage .find-input').width).not.toBe('calc(100% - 28px)');
    resize(185, 380);
    expect(computed('.jump-latest').width).toBe('26px');
    resize(185, 381);
    expect(computed('.jump-latest').width).not.toBe('26px');
    for (const width of [185, 205, 304, 305, 328, 329]) {
      resize(width, 520);
      const jump = computed('.jump-latest');
      expect(jump.width === '30px').toBe(width <= 304);
      expect(jump.fontSize === '0px').toBe(width <= 304);
      expect(jump.insetInlineEnd === '4px').toBe(width <= 328);
    }
    resize(1172, 780);
    expect(computed('.jump-latest').width).not.toBe('26px');
    expect(computed('.composer-stop').height).not.toBe('24px');
  } finally {
    shell.remove();
    style.remove();
  }
});

it('leaves a reachable transcript row beside an expanded question without shrinking Find or a single answer field', async () => {
  const css = await workbenchStyles();
  const style = document.createElement('style');
  const rules = [
    /^(?:\.workbench-scroll-wrap(?:\[data-session-find\])?|\.jump-latest|\.session-find-bar ~ \.jump-latest) \{[^}]*\}/gm,
    /^\.workbench-shell:has\(\.question-dock[^{\n]+ \{[^}]*\}/gm,
    /^\.workbench-scroll-wrap:not\(\[data-session-find\]\) ~ \.composer-stage \{[^}]*\}/gm,
    /^\.question-dock[^ {\n]* \{[^}]*\}/gm,
  ];
  style.textContent = rules.flatMap(rule => css.match(rule) ?? []).join('\n');
  const shell = document.createElement('div');
  shell.className = 'workbench-shell';
  shell.style.setProperty('--ui-zoom', '1.2');
  shell.innerHTML = '<div class="workbench-scroll-wrap"><div class="workbench-scroll"></div><button class="jump-latest"></button></div>' +
    '<section class="composer-stage"><div class="composer-dock"><div class="question-dock"></div></div></section>';
  document.head.append(style);
  document.body.append(shell);
  try {
    const wrap = shell.querySelector<HTMLElement>('.workbench-scroll-wrap')!;
    const dock = shell.querySelector<HTMLElement>('.question-dock')!;
    const jump = shell.querySelector('button')!;
    expect(getComputedStyle(wrap).flexBasis).toBe('56px');
    expect(getComputedStyle(wrap).flexShrink).toBe('0');
    expect(getComputedStyle(dock).minHeight).toBe('220px');
    expect(getComputedStyle(jump).width).toBe('24px');
    expect(getComputedStyle(jump).insetInlineEnd).toBe('2px');
    expect(getComputedStyle(jump).outlineOffset).toBe('0px');
    expect(getComputedStyle(jump).fontSize).toBe('0px');
    dock.dataset.questionMulti = 'true';
    expect(getComputedStyle(dock).minHeight).toBe('220px');
    dock.dataset.mcpForm = 'true';
    const cap = parseFloat(getComputedStyle(dock).maxHeight);
    expect(cap).toBeGreaterThan(274);
    expect(getComputedStyle(wrap).flexBasis).toBe('56px');
    dock.dataset.minimized = 'true';
    expect(getComputedStyle(wrap).flexBasis).toBe('0px');
    expect(getComputedStyle(dock).minHeight).toBe('0px');
    expect(getComputedStyle(jump).fontSize).not.toBe('0px');
    delete dock.dataset.minimized;
    wrap.dataset.sessionFind = 'true';
    wrap.insertAdjacentHTML('afterbegin', '<div class="session-find-bar"></div>');
    expect(getComputedStyle(wrap).minHeight).toBe('94px');
    expect(parseFloat(getComputedStyle(dock).maxHeight) - cap).toBeCloseTo(56);
    expect(getComputedStyle(jump).insetInlineStart).toBe('10px');
    delete dock.dataset.mcpForm;
    delete dock.dataset.questionMulti;
    expect(getComputedStyle(dock).minHeight).toBe('166px');
    delete wrap.dataset.sessionFind;
    wrap.firstElementChild!.remove();
    dock.remove();
    expect(getComputedStyle(wrap).flexBasis).toBe('auto');
    expect(getComputedStyle(jump).fontSize).not.toBe('0px');
  } finally {
    shell.remove();
    style.remove();
  }
});

it('reserves the Find row above the scrollport and keeps Jump to latest clear of hits', async () => {
  // Vitest stubs CSS imports. Use the real transcript rules, excluding
  // unrelated and container-specific overrides that jsdom cannot measure.
  const css = await workbenchStyles();
  const style = document.createElement('style');
  // A child :has() on the new bar forces WebKit to revisit every
  // message. The workbench supplies the same open state on the wrapper.
  expect(css).not.toMatch(/:has\(\s*>\s*\.session-find-bar\s*\)/);
  const rules = [
    /^(?:\.workbench-scroll-wrap[^{}\n]*|\.find-bar|\.session-find-bar ~ \.jump-latest|\.jump-latest) \{[^}]*\}/gm,
    /^\.workbench-scroll-wrap:not\([^{]+\.tool-summary-row \{[^}]*\}/gm,
    /^\.md-formula(?:-host|\[data-view="rendered"\] > \.md-formula-text) \{[^}]*\}/gm,
    /^:is\(\.workbench-scroll-wrap[^{]+\.md-formula-(?:host|text) \{[^}]*\}/gm,
    /^(?:\.session-find-bar \+ \.workbench-scroll )?\.session-link-label \{[^}]*\}/gm,
  ];
  style.textContent = rules.flatMap(rule => css.match(rule) ?? []).join('\n');
  document.head.append(style);
  const wrap = document.createElement('div');
  wrap.className = 'workbench-scroll-wrap';
  const bar = document.createElement('div');
  bar.className = 'find-bar session-find-bar';
  const jump = document.createElement('button');
  jump.className = 'jump-latest';
  const scroll = document.createElement('div');
  scroll.className = 'workbench-scroll';
  scroll.innerHTML = '<div class="tool-timeline" data-tool-group><div class="tool-summary-row"></div></div>' +
    '<span class="md-formula" data-view="rendered"><span class="md-formula-text">$x$</span>' +
    '<span class="md-formula-host"></span></span><span class="session-link-label">Session</span>';
  const computed = (selector: string) => getComputedStyle(scroll.querySelector<HTMLElement>(selector)!);
  const closed = () => {
    expect(computed('.tool-summary-row').position).toBe('sticky');
    expect(computed('.md-formula-text').position).toBe('absolute');
    expect(computed('.md-formula-host').display).toBe('inline-block');
    expect(computed('.session-link-label').whiteSpace).toBe('nowrap');
  };
  const spacer = document.createElement('span');
  spacer.hidden = true;
  wrap.append(spacer, scroll, jump);
  document.body.append(wrap);
  try {
    const normal = getComputedStyle(jump).inset;
    expect(getComputedStyle(jump).insetInlineEnd).toBe('24px');
    closed();
    wrap.dataset.sessionFind = 'true';
    scroll.before(bar);
    expect(computed('.tool-summary-row').position).not.toBe('sticky');
    expect(computed('.md-formula-text').position).toBe('static');
    expect(computed('.md-formula-host').display).toBe('none');
    expect(computed('.session-link-label').whiteSpace).toBe('normal');
    expect(getComputedStyle(wrap).flexDirection).toBe('column');
    expect(getComputedStyle(bar).position).toBe('relative');
    expect(getComputedStyle(bar).flexShrink).toBe('0');
    expect(getComputedStyle(jump).inset).toMatch(/^\d+px auto auto \d+px$/);
    expect(getComputedStyle(jump).insetInline).toBe('10px auto');
    expect(getComputedStyle(bar).marginInlineEnd).toBe('12px');
    bar.remove();
    delete wrap.dataset.sessionFind;
    closed();
    expect(getComputedStyle(jump).inset).toBe(normal);
    expect(getComputedStyle(wrap).flexDirection).not.toBe('column');
  } finally {
    wrap.remove();
    style.remove();
  }
});

it('gives the preview number and slider their own row before the paging buttons overlap them', async () => {
  const css = await workbenchStyles();
  const style = document.createElement('style');
  const base = css.match(/^\.find-preview-[^\n{}]*\{[^}]*\}/gm)?.join('\n') ?? '';
  const sizes = [...css.matchAll(/^@container workbench-shell \(max-width: (\d+)px\) \{([\s\S]*?)^\}/gm)];
  const wrap = document.createElement('div');
  wrap.className = 'workbench-scroll-wrap';
  document.head.append(style);
  document.body.append(wrap);
  const root = createRoot(wrap);
  const input = createRef<HTMLInputElement>();
  const change = vi.fn();
  try {
    const previews = Array.from({ length: 7 }, (_, index) => ({
      source: 'Reply' as const, before: '', match: 'query', after: '', index,
    }));
    act(() => root.render(createElement(FindBar, {
      query: 'query', current: 5, total: 42, previews, inputRef: input,
      onQueryChange: change, onNext: change, onPrevious: change, onClose: change, onBrowse: change, onPick: change,
    })));
    act(() => wrap.querySelector<HTMLButtonElement>('.find-preview-trigger')!.click());
    const computed = (selector: string) => getComputedStyle(wrap.querySelector<HTMLElement>(selector)!);
    for (const width of [104, 184, 185, 240, 280, 281, 680]) {
      style.textContent = base + '\n' + sizes
        .filter(([, max, rules]) => width <= Number(max) && rules.includes('.find-preview-'))
        .map(([, , rules]) => rules).join('\n');
      expect(computed('.find-preview-pages').gridTemplateColumns).toBe(width <= 280
        ? 'repeat(4, minmax(0px, 1fr))' : 'auto auto minmax(0px, 1fr) auto auto');
      if (width <= 280) {
        expect(computed('.find-preview-position').gridArea).toBe('1 / 1 / 2 / -1');
        expect(computed('.find-preview-pages .find-button').width).toBe('min(100%, 40px)');
      }
      expect(computed('.find-preview-range').minWidth).toBe(width <= 280 ? '44px' : '36px');
      expect(document.activeElement).toBe(input.current);
    }
    expect(change).not.toHaveBeenCalled();
  } finally {
    act(() => root.unmount());
    wrap.remove();
    style.remove();
  }
});

it('fits previews above the resized terminal at zoom and keeps the selected option in the list', () => {
  const shell = document.createElement('div');
  shell.className = 'workbench-shell';
  const wrap = document.createElement('div');
  wrap.className = 'workbench-scroll-wrap';
  shell.append(wrap);
  document.body.append(shell);
  const root = createRoot(wrap);
  const input = createRef<HTMLInputElement>();
  const change = vi.fn();
  let resize!: () => void;
  const disconnect = vi.fn();
  const observe = vi.fn();
  vi.stubGlobal('ResizeObserver', class {
    constructor(callback: () => void) { resize = callback; }
    observe = observe;
    disconnect = disconnect;
  });
  try {
    const previews = Array.from({ length: 7 }, (_, index) => ({
      source: 'Reply' as const, before: '', match: 'query', after: '', index,
    }));
    act(() => root.render(createElement(FindBar, {
      query: 'query', current: 5, total: 42, previews, inputRef: input,
      onQueryChange: change, onNext: change, onPrevious: change, onClose: change, onBrowse: change, onPick: change,
    })));
    act(() => wrap.querySelector<HTMLButtonElement>('.find-preview-trigger')!.click());
    const menu = wrap.querySelector<HTMLElement>('.find-previews')!;
    const list = menu.querySelector<HTMLElement>('[role="listbox"]')!;
    const item = list.querySelector<HTMLElement>('[aria-selected="true"]')!;
    Object.defineProperty(shell, 'currentCSSZoom', { value: 1.2 });
    shell.getBoundingClientRect = () => new DOMRect(10, 40, 620, 460);
    menu.getBoundingClientRect = () => new DOMRect(80, 140, 300, 290);
    Object.defineProperty(list, 'clientHeight', { get: () => Number.parseInt(menu.style.getPropertyValue('--find-preview-room')) - 40 });
    Object.defineProperties(item, { offsetTop: { value: 200 }, offsetHeight: { value: 40 } });
    expect(observe).toHaveBeenCalledWith(shell);
    expect(observe).toHaveBeenCalledWith(wrap);
    resize();
    expect(menu.style.getPropertyValue('--find-preview-room')).toBe('300px');
    expect(list.scrollTop).toBe(0);
    shell.getBoundingClientRect = () => new DOMRect(10, 40, 620, 268);
    resize();
    expect(menu.style.getPropertyValue('--find-preview-room')).toBe('140px');
    expect(list.scrollTop).toBe(140);
    expect(document.activeElement).toBe(input.current);
    expect(change).not.toHaveBeenCalled();
  } finally {
    act(() => root.unmount());
    vi.unstubAllGlobals();
    shell.remove();
  }
  expect(disconnect).toHaveBeenCalled();
});
