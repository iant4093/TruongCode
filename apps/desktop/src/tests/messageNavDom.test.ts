// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { describe, expect, it, vi } from 'vitest';
import { effectiveKeymap, type EffectiveKeymap } from '../lib/keymap';
import { MessageNav } from '../components/MessageNav';
import { adjacentPrompt, commandPrompts, filterPrompts, promptRows, scrollToPrompt } from '../lib/messageNav';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const rows = promptRows([
  { id: 'intro', request: null },
  { id: 'pending', request: { id: null, text: 'Still queued', createdAt: null }, steerPending: true },
  { id: 'one', request: { id: 'user-1', text: ' Fix\n  the imports ', createdAt: 1 } },
  { id: 'two', request: { id: 'user-2', text: 'Please test', createdAt: 2, steered: true } },
  { id: 'three', request: { id: null, text: '', createdAt: null, attachments: [{ kind: 'pdf', name: 'Specs.pdf' }] } },
]);

describe('message navigation', () => {
  it('binds commands to visible user turns only, including local attachments and injected steers', () => {
    const scroller = document.body.appendChild(document.createElement('div'));
    const first = { id: 'first', request: { id: 'a', createdAt: 1, text: '', attachments: [
      { kind: 'pdf' as const, name: 'notes.pdf' },
    ] } };
    const last = { id: 'last', request: { id: 'b', createdAt: 2, text: 'next', steered: true } };
    const report = { id: 'report', request: { id: 'c', createdAt: 3, text: '', report: { label: 'Background report' } } };
    const pending = { id: 'later', request: { ...last.request, id: null }, steerPending: true };
    const turns = [{ id: 'intro', request: null }, report, first, last, pending];
    try {
      scroller.innerHTML = '<div class="transcript-content"><div class="turns">' +
        '<article data-prompt-turn data-turn-id="first"></article>' +
        '<article data-prompt-turn data-turn-id="last"></article></div></div>';
      const current = (cursor = 'first') =>
        commandPrompts(scroller, 'chat', { sessionId: 'chat', turnId: cursor, scrollTop: 0 }, turns);
      expect(current()).toMatchObject({ first: 'first', last: 'last', previous: undefined, next: 'last' });
      expect(current('last')).toMatchObject({ previous: 'first', next: null });
      expect(commandPrompts(scroller, 'chat', null, [report, pending])).toBeUndefined();
      expect(commandPrompts(scroller, 'chat', null, [last, first])).toBeUndefined();
      expect(commandPrompts(scroller, 'chat', null, [first, { ...last, request: first.request }])).toBeUndefined();
      pending.steerPending = false;
      expect(current()).toBeUndefined();
      pending.steerPending = true;
      scroller.dataset.dockCovered = 'true';
      expect(current()).toBeUndefined();
      delete scroller.dataset.dockCovered;
      scroller.querySelector('article')!.hidden = true;
      expect(current()).toBeUndefined();
    } finally {
      scroller.remove();
    }
  });

  it('lists user prompts only and filters by text or chronological number', () => {
    expect(rows.map((row) => row.label)).toEqual(['Fix the imports', 'Please test', 'Specs.pdf']);
    expect(filterPrompts(rows, '').map((row) => row.number)).toEqual([3, 2, 1]);
    expect(filterPrompts(rows, 'TEST')).toEqual([rows[1]]);
    expect(filterPrompts(rows, '#1')).toEqual([rows[0]]);
  });

  it('keeps one cursor per active session and steps back from the end without wrapping', () => {
    const scroller = document.createElement('div');
    scroller.innerHTML = '<div class="transcript-content"><div class="turns">' +
      rows.map(({ turnId }) => `<article data-prompt-turn data-turn-id="${turnId}"><div class="turn-request-row"></div></article>`).join('') +
      '<article data-turn-id="assistant"></article></div></div>';
    Object.defineProperties(scroller, { scrollHeight: { value: 600 }, clientHeight: { value: 300 } });
    scroller.scrollTop = 300;
    expect(adjacentPrompt(scroller, 'a', null, -1)).toBe('three');
    expect(adjacentPrompt(scroller, 'a', null, 1)).toBeUndefined();
    const cursor = scrollToPrompt(scroller, 'a', 'two');
    expect(cursor?.turnId).toBe('two');
    expect(adjacentPrompt(scroller, 'a', cursor, -1)).toBe('one');
    expect(adjacentPrompt(scroller, 'a', cursor, 1)).toBe('three');
    expect(adjacentPrompt(scroller, 'b', cursor, -1)).toBe('two');
    expect(adjacentPrompt(scroller, 'a', scrollToPrompt(scroller, 'a', 'three'), 1)).toBeNull();
    expect(adjacentPrompt(scroller, 'a', scrollToPrompt(scroller, 'a', 'one'), -1)).toBeUndefined();
    scroller.scrollTop = 300;
    expect(adjacentPrompt(scroller, 'a', cursor, -1)).toBe('three');
    expect(scrollToPrompt(scroller, 'a', 'assistant')).toBeNull();
  });

  it('moves only through the current message results and leaves selection and composition alone', () => {
    const container = document.createElement('div');
    document.body.appendChild(container);
    const root = createRoot(container);
    const onPick = vi.fn();
    const onDismiss = vi.fn();
    const show = (pickerKeymap: EffectiveKeymap) => act(() => {
      root.render(createElement(MessageNav, { rows, onPick, onDismiss, pickerKeymap }));
    });
    const key = (key: string, options: KeyboardEventInit = {}) => {
      const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options });
      act(() => { document.activeElement?.dispatchEvent(event); });
      return event.defaultPrevented;
    };
    try {
      show(effectiveKeymap({}, true));
      const field = container.querySelector<HTMLInputElement>('[role=combobox]')!;
      const selected = () => document.getElementById(field.getAttribute('aria-activedescendant') ?? '');
      const control = { ctrlKey: true };
      expect(key('n', control)).toBe(true);
      expect(selected()?.textContent).toContain('Please test');
      for (const options of [control, { shiftKey: true }, { metaKey: true }, { altKey: true }, { keyCode: 229 }]) {
        expect(key('ArrowUp', options)).toBe(false);
      }
      act(() => { field.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
      expect(key('p', control)).toBe(false);
      expect(key('Enter')).toBe(false);
      act(() => { field.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
      expect(selected()?.textContent).toContain('Please test');
      expect(key('p', control)).toBe(true);
      expect(selected()?.textContent).toContain('Specs.pdf');
      show(effectiveKeymap({ quickOpen: ['Ctrl+N'] }, true));
      expect(field.getAttribute('aria-keyshortcuts')).toBe('Control+P');
      expect(key('n', control)).toBe(false);
      show(effectiveKeymap({}, false));
      expect(key('p', control)).toBe(false);
      expect(selected()?.textContent).toContain('Specs.pdf');
      expect(onPick).not.toHaveBeenCalled();
      expect(onDismiss).not.toHaveBeenCalled();
    } finally {
      act(() => root.unmount());
      container.remove();
    }
  });

  it('focuses search, wraps keyboard selection, filters, handles clicks and closes with Escape', () => {
    const container = document.createElement('div');
    document.body.appendChild(container);
    const root = createRoot(container);
    const onPick = vi.fn();
    const onDismiss = vi.fn();
    const key = (key: string) => act(() => {
      document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
    });
    try {
      act(() => root.render(createElement(MessageNav, { rows, onPick, onDismiss })));
      const input = container.querySelector<HTMLInputElement>('[role=combobox]')!;
      expect(document.activeElement).toBe(input);
      const selected = () => document.getElementById(input.getAttribute('aria-activedescendant') ?? '');
      expect(selected()?.textContent).toContain('Specs.pdf');
      expect(selected()?.textContent).toContain('Prompt 3 of 3 loaded');
      key('ArrowUp');
      expect(selected()?.textContent).toContain('Fix the imports');
      key('Enter');
      expect(onPick).toHaveBeenCalledWith('one');
      const search = (text: string) => act(() => {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(input, text);
        input.dispatchEvent(new Event('input', { bubbles: true }));
      });
      search('absent');
      expect(selected()).toBeNull();
      key('Enter');
      expect(onPick).toHaveBeenCalledTimes(1);
      search('test');
      expect(container.querySelectorAll('[role=option]')).toHaveLength(1);
      expect(selected()?.textContent).toContain('Prompt 2 of 3 loaded');
      act(() => selected()?.click());
      expect(onPick).toHaveBeenLastCalledWith('two');
      key('Tab');
      expect(document.activeElement).toBe(container.querySelector('button'));
      key('Tab');
      expect(document.activeElement).toBe(input);
      key('Escape');
      expect(onDismiss).toHaveBeenCalledOnce();
    } finally {
      act(() => root.unmount());
      container.remove();
    }
  });
});

it.each([0.8, 0.9, 1, 1.1, 1.2])('scrolls forward, backward and to clamped prompt edges at scale %s', (scale) => {
  const scroller = document.createElement('div');
  scroller.innerHTML = '<div class="transcript-content"><div class="turns"></div></div>';
  const group = scroller.querySelector('.turns')!;
  let top = 350;
  Object.defineProperties(scroller, {
    scrollHeight: { value: 1200 }, clientHeight: { value: 200 },
    currentCSSZoom: { value: scale },
    scrollTop: { get: () => top, set: (n) => { top = Math.max(0, Math.min(1000, n)); } },
  });
  vi.spyOn(scroller, 'getBoundingClientRect').mockReturnValue({ top: 92 } as DOMRect);
  const offsets = [0, 200, 372, 780, 1190];
  for (const y of offsets) {
    const target = document.createElement('article');
    target.dataset.promptTurn = '';
    target.dataset.turnId = String(y);
    vi.spyOn(target, 'getBoundingClientRect').mockImplementation(() =>
      ({ top: 92 + scale * (y - top) }) as DOMRect);
    group.appendChild(target);
  }
  expect(adjacentPrompt(scroller, 'chat', null, -1)).toBe('200');
  for (const [id, wanted] of [['780', 764], ['200', 184], ['1190', 1000], ['0', 0]] as const) {
    const cursor = scrollToPrompt(scroller, 'chat', id);
    expect(cursor?.scrollTop).toBeCloseTo(wanted);
    expect(scroller.scrollTop).toBeCloseTo(wanted);
    expect(cursor?.turnId).toBe(id);
  }
  expect(scrollToPrompt(scroller, 'chat', 'missing')).toBeNull();
});

it('keeps the requested inset after a long reverse jump with WebKit integer offsets at 90%', () => {
  const scroller = document.createElement('div');
  scroller.innerHTML = '<div class="transcript-content"><div class="turns">' +
    '<article data-prompt-turn data-turn-id="earlier"></article></div></div>';
  let top = 15498;
  Object.defineProperties(scroller, {
    currentCSSZoom: { value: 0.9 },
    scrollTop: { get: () => top, set: (n) => { top = Math.floor(Math.floor(Math.floor(n) * 0.9) / 0.9); } },
  });
  const row = scroller.querySelector('article')!;
  vi.spyOn(row, 'getBoundingClientRect').mockReturnValue({ top: -11507.5 } as DOMRect);
  expect(scrollToPrompt(scroller, 'chat', 'earlier')?.scrollTop).toBe(2695);
});

it('shows the hit, verified send time and number without selecting a new arrival', () => {
  const container = document.createElement('div');
  document.body.appendChild(container);
  const root = createRoot(container);
  const hit = 'early '.repeat(100) + '<a>Deep Needle</a>';
  const fixtures = [
    { id: 'first', request: { id: 'a', text: hit, createdAt: 1700000000123 } },
    { id: 'second', request: { id: 'b', text: 'Needle on another row', createdAt: null } },
    { id: 'last', request: { id: 'c', text: 'Newest needle', createdAt: 9e15 } },
  ];
  const onPick = vi.fn();
  const render = (count: number) => act(() => {
    root.render(createElement(MessageNav, {
      rows: promptRows(fixtures.slice(0, count)), onPick, onDismiss: vi.fn(),
    }));
  });
  const selected = () => container.querySelector('[aria-selected="true"]')!;
  try {
    render(1);
    const field = container.querySelector<HTMLInputElement>('input')!;
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, 'needle');
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(selected().querySelector('mark')?.textContent).toBe('Needle');
    expect(selected().querySelector('.message-excerpt')?.textContent).toContain('<a>Deep Needle</a>');
    expect(selected().querySelector('a')).toBeNull();
    const time = selected().querySelector('time')!;
    expect(time.dateTime).toBe('2023-11-14T22:13:20.123Z');
    expect(time.getAttribute('aria-label')).toContain(time.title);
    act(() => field.setSelectionRange(1, 5));
    render(3);
    expect(container.querySelectorAll('time')).toHaveLength(1);
    expect(selected().textContent).toContain('Prompt 1 of 3 loaded');
    expect(field.getAttribute('aria-activedescendant')).toBe(selected().id);
    expect(document.activeElement).toBe(field);
    expect([field.selectionStart, field.selectionEnd]).toEqual([1, 5]);
    act(() => { field.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })); });
    expect(onPick).toHaveBeenCalledWith('first');
  } finally {
    act(() => root.unmount());
    container.remove();
  }
});
