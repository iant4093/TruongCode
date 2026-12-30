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

it('reserves the Find row above the scrollport and keeps Jump to latest clear of hits', async () => {
  // Vitest stubs CSS imports. Use the real transcript rules, excluding
  // unrelated and container-specific overrides that jsdom cannot measure.
  const { readFileSync } = await import('node:fs' as string) as { readFileSync(path: string, encoding: 'utf8'): string };
  const { resolve } = await import('node:path' as string) as { resolve(...parts: string[]): string };
  const css = readFileSync(resolve(expect.getState().testPath!, '../../styles/workbench.css'), 'utf8');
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
