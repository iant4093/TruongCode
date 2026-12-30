// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { MessageNav } from '../components/MessageNav';
import { mousePosition, observeMousePosition } from '../lib/mousePosition';
import { setFieldValue } from '../lib/fieldEdit';
import * as find from '../lib/find';
import { type PromptRow } from '../lib/messageNav';
import { PROMPT_HEIGHT, PROMPT_WINDOW_THRESHOLD } from '../lib/messageNavWindow';

const source = Array.from({ length: 510 }, (_, i): PromptRow => ({
  number: i + 1, turnId: 'row-' + (i + 1), createdAt: 1700000000000 + i,
  label: 'Request ' + (i + 1) + (i % 2 ? ' Élan' : ' initial') + ' · ' + 'x'.repeat(200) + ' Ref-' + (i + 1) + '!',
}));
const onPick = vi.fn();
const onFull = vi.fn();
const onDismiss = vi.fn();
let root: Root;
let container: HTMLDivElement;
let resize: (() => void) | undefined;
let disconnected: ReturnType<typeof vi.fn>;
let height: number;

const list = () => container.querySelector<HTMLElement>('[role=listbox]')!;
const field = () => container.querySelector<HTMLInputElement>('[role=combobox]')!;
const options = () => [...list().querySelectorAll<HTMLElement>('[role=option]')];
const selected = () => document.getElementById(field().getAttribute('aria-activedescendant') ?? '');
const action = () => container.querySelector<HTMLButtonElement>('.message-nav .palette-clear')!;
const key = (key: string, extra: KeyboardEventInit = {}) => {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...extra });
  act(() => { field().dispatchEvent(event); });
  return event.defaultPrevented;
};
const query = (text: string) => act(() => setFieldValue(field(), text, text.length));
const scroll = (to: number) => act(() => {
  list().scrollTop = to;
  list().dispatchEvent(new Event('scroll'));
});
const hover = (target: Element, clientX: number, extra: PointerEventInit = {}) => act(() => {
  target.dispatchEvent(new PointerEvent('pointermove', {
    bubbles: true, pointerType: 'mouse', isPrimary: true, clientX, clientY: 160, ...extra,
  }));
});

function show(count: number, { readingKeys = false, fork = false, reviewing = false } = {}) {
  act(() => root.render(createElement(MessageNav, {
    rows: source.slice(0, count), onPick, onDismiss, readingKeys,
    fork: fork ? { total: count, reviewing, onFull } : undefined,
  })));
}

beforeEach(() => {
  height = 408;
  disconnected = vi.fn();
  resize = undefined;
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('ResizeObserver', class {
    constructor(fn: () => void) { resize = fn; }
    observe(target: HTMLElement) {
      Object.defineProperty(target, 'clientHeight', { get: () => height, configurable: true });
      resize!();
    }
    disconnect = disconnected;
  });
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.clearAllMocks();
});

it('retains the flat list for assistive navigation and small result sets', () => {
  show(PROMPT_WINDOW_THRESHOLD);
  expect(options()).toHaveLength(PROMPT_WINDOW_THRESHOLD);
  show(300, { readingKeys: true });
  expect(options()).toHaveLength(300);
  expect(selected()?.getAttribute('aria-setsize')).toBeNull();
  expect(resize).toBeUndefined();
  show(300);
  expect(options().length).toBeLessThan(30);
  const oldObserver = resize!;
  show(300, { readingKeys: true });
  expect(disconnected).toHaveBeenCalledOnce();
  act(() => oldObserver());
  expect(options()).toHaveLength(300);
  expect(selected()?.textContent).toContain('Request ' + PROMPT_WINDOW_THRESHOLD);
});

it.each([
  { count: 20, fork: false }, { count: 300, fork: false },
  { count: 20, fork: true }, { count: 300, fork: true },
])('re-enters visible prompts after manual scrolling ($count prompts, fork $fork)', ({ count, fork }) => {
  height = PROMPT_HEIGHT * 3;
  show(count, { fork });
  expect(selected()?.textContent).toContain(fork ? 'Full session' : 'Prompt ' + count);
  const first = count === 20 ? 10 : 110;
  const top = PROMPT_HEIGHT * first + 6;
  vi.spyOn(list(), 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 140, 400, height));
  scroll(top);
  expect(list().scrollTop).toBe(top);
  expect(field().hasAttribute('aria-activedescendant')).toBe(false);
  expect(options().some(row => row.getAttribute('aria-selected') === 'true')).toBe(false);
  expect(key('Enter')).toBe(true);
  expect(key('ArrowUp', { isComposing: true })).toBe(false);
  expect(onPick).not.toHaveBeenCalled();
  expect(onFull).not.toHaveBeenCalled();
  const number = count - first + (fork ? 1 : 0);
  const targets = Array.from({ length: 3 }, (_, i) => {
    const row = options().find(row => row.querySelector('.message-number')?.textContent === '#' + (number - i))!;
    vi.spyOn(row, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 140 + PROMPT_HEIGHT * i, 400, PROMPT_HEIGHT));
    return row;
  });
  key(fork ? 'ArrowDown' : 'PageDown');
  const index = fork ? 0 : 2;
  expect(selected()).toBe(targets[index]);
  key('Enter');
  expect(onPick).toHaveBeenCalledExactlyOnceWith('row-' + (number - index));
  expect(onFull).not.toHaveBeenCalled();
});

it('refuses a clipped Full session before scroll delivery, then permits an explicit filter', () => {
  show(145, { fork: true });
  vi.spyOn(selected()!, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, -8, 400, PROMPT_HEIGHT));
  key('Enter');
  expect(selected()).toBeNull();
  expect(onFull).not.toHaveBeenCalled();
  query('#12');
  expect(selected()?.textContent).toContain('Prompt 12 of 145');
  key('Enter');
  expect(onPick).toHaveBeenCalledExactlyOnceWith('row-12');
  expect(onFull).not.toHaveBeenCalled();
});

it('does not turn a disappeared fork boundary into Full session on refresh', () => {
  show(30, { fork: true });
  key('ArrowDown');
  expect(selected()?.textContent).toContain('Prompt 30 of 30');
  show(29, { fork: true });
  key('Enter');
  show(30, { fork: true });
  key('Enter');
  expect(selected()).toBeNull();
  expect(onFull).not.toHaveBeenCalled();
  expect(onPick).not.toHaveBeenCalled();
  act(() => options()[2].click());
  expect(onPick).toHaveBeenCalledExactlyOnceWith('row-29');
});

it('spends excerpt work only on mounted rows, including after filtering and changing the selection', () => {
  const format = vi.spyOn(find, 'findSnippet');
  show(510);
  expect(options().length).toBeLessThan(30);
  expect(format.mock.calls.length).toBeLessThan(30);
  expect(selected()?.getAttribute('aria-posinset')).toBe('1');
  expect(selected()?.getAttribute('aria-setsize')).toBe('510');
  format.mockClear();
  query('élan');
  expect(selected()?.getAttribute('aria-setsize')).toBe('255');
  expect(selected()?.querySelector('mark')?.textContent).toBe('Élan');
  expect(format.mock.calls.length).toBeLessThan(30);
  format.mockClear();
  key('ArrowDown');
  expect(selected()?.textContent).toContain('Prompt 508 of 510 loaded');
  expect(format).not.toHaveBeenCalled();
  query('ref-27!');
  expect(options()).toHaveLength(1);
  expect(selected()?.querySelector('mark')?.textContent).toBe('Ref-27!');
  key('Enter');
  expect(onPick).toHaveBeenCalledExactlyOnceWith('row-27');
  query('no matches');
  expect(selected()).toBeNull();
  expect(key('PageDown')).toBe(false);
});

it('pins a distant selection, retains the browsed row through incoming prompts and resizes, and accepts the actual clicked row', () => {
  show(300);
  const top = 145 * PROMPT_HEIGHT + 12;
  scroll(top);
  const original = selected();
  expect(original?.textContent).toContain('Request 300');
  expect(options()[1].getAttribute('aria-posinset')).toBe('140');
  expect(options().length).toBeLessThan(30);
  expect(list().querySelectorAll('[aria-selected=true]')).toHaveLength(1);
  show(301);
  expect(list().scrollTop).toBe(top + PROMPT_HEIGHT);
  expect(selected()).toBe(original);
  expect(selected()?.getAttribute('aria-posinset')).toBe('2');
  expect(selected()?.getAttribute('aria-setsize')).toBe('301');
  height = 156;
  act(() => resize!());
  expect(options().length).toBeLessThan(21);
  expect(document.activeElement).toBe(field());
  key('Enter');
  expect(onPick).toHaveBeenCalledExactlyOnceWith('row-300');
  const other = options().find(row => row.textContent?.includes('Prompt 155 of'));
  expect(other).toBeTruthy();
  act(() => other!.click());
  expect(onPick).toHaveBeenLastCalledWith('row-155');
});

it('pages by the viewport with clamped edges, wraps only arrows and leaves composition and editing chords alone', () => {
  show(240);
  for (const keys of [{ ctrlKey: true }, { metaKey: true }, { altKey: true }, { shiftKey: true },
    { isComposing: true }, { keyCode: 229 }]) expect(key('PageDown', keys)).toBe(false);
  expect(key('Home')).toBe(false);
  expect(key('End')).toBe(false);
  act(() => { field().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
  expect(key('PageDown')).toBe(false);
  act(() => { field().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
  const reveal = vi.fn();
  selected()!.scrollIntoView = reveal;
  scroll(80 * PROMPT_HEIGHT);
  expect(key('PageUp')).toBe(true);
  expect(reveal).toHaveBeenCalledOnce();
  expect(selected()?.textContent).toContain('#240');
  expect(key('PageDown')).toBe(true);
  expect(selected()?.textContent).toContain('#230');
  key('PageUp');
  key('ArrowUp');
  expect(selected()?.getAttribute('aria-posinset')).toBe('240');
  key('PageDown');
  expect(selected()?.getAttribute('aria-posinset')).toBe('240');
  key('Enter');
  expect(onPick).toHaveBeenCalledExactlyOnceWith('row-1');
  key('ArrowDown');
  expect(selected()?.getAttribute('aria-posinset')).toBe('1');
});

it('counts the full-session option once, hides it on search and returns to the clicked fork boundary after review', () => {
  show(240, { fork: true });
  expect(selected()?.textContent).toBe('Full session');
  expect(selected()?.getAttribute('aria-setsize')).toBe('241');
  key('PageDown');
  expect(selected()?.textContent).toContain('Prompt 231 of 240');
  key('PageUp');
  key('Enter');
  expect(onFull).toHaveBeenCalledOnce();
  query('Request');
  expect(selected()?.getAttribute('aria-setsize')).toBe('240');
  scroll(170 * PROMPT_HEIGHT);
  const option = options().find(item => item.textContent?.includes('Prompt 70 of'))!;
  act(() => option.click());
  expect(onPick).toHaveBeenCalledExactlyOnceWith('row-70');
  show(240, { fork: true, reviewing: true });
  key('Enter');
  show(240, { fork: true });
  expect(field().value).toBe('Request');
  expect(field().getAttribute('aria-activedescendant')).toBe(selected()?.id);
  expect(selected()?.textContent).toContain('Prompt 70 of 240');
  expect(onPick).toHaveBeenCalledTimes(1);
});

const fileRows = source.map(row => ({
  ...row, count: 2, label: 'Image One.png · PDF Label-' + row.number + '.pdf',
}));

function showFiles(media = fileRows, readingKeys = false) {
  act(() => root.render(createElement(MessageNav, { rows: source, media, onPick, onDismiss, readingKeys })));
}

const switchView = (index: number) => act(() => {
  container.querySelectorAll<HTMLButtonElement>('.message-nav-modes button')[index].click();
});

it.each([false, true])('restores the filter, caret, scroll and selected prompt for each view (reading keys: %s)', readingKeys => {
  showFiles(fileRows, readingKeys);
  query('request');
  key('ArrowDown');
  field().setSelectionRange(1, 3, 'backward');
  scroll(180);
  switchView(1);
  expect(field().getAttribute('aria-label')).toBe('Search attachment names');
  expect(field().value).toBe('');
  expect(list().scrollTop).toBe(0);
  expect(selected()?.title).toBe('Image One.png · PDF Label-510.pdf');
  expect(options().length).toBeLessThanOrEqual(readingKeys ? 510 : 30);
  query('LABEL');
  scroll(1260);
  switchView(0);
  expect(field().value).toBe('request');
  expect([field().selectionStart, field().selectionEnd, field().selectionDirection]).toEqual([1, 3, 'backward']);
  expect(list().scrollTop).toBe(180);
  expect(selected()?.textContent).toContain('Request 509');
  expect(document.activeElement).toBe(field());
  switchView(1);
  expect(list().scrollTop).toBe(1260);
  expect(field().value).toBe('LABEL');
  query('label-38.');
  expect(selected()?.querySelector('mark')?.textContent).toBe('Label-38.');
  key('Enter', { repeat: true });
  key('Enter', { isComposing: true });
  key('Enter', { altKey: true });
  expect(onPick).not.toHaveBeenCalled();
  key('Enter');
  expect(onPick).toHaveBeenCalledExactlyOnceWith('row-38', fileRows[37]);
});

it('does not reuse an attachment selection after replacement, a stale press or a clipped option', () => {
  showFiles();
  switchView(1);
  const prior = selected()!;
  act(() => { prior.dispatchEvent(new MouseEvent('mousedown', { bubbles: true })); });
  const refreshed = fileRows.map(row => ({ ...row, label: 'Image Changed.png' }));
  showFiles(refreshed);
  act(() => { prior.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 })); });
  key('Enter');
  expect(onPick).not.toHaveBeenCalled();
  expect(selected()).toBeNull();
  query('#47');
  const clipped = selected()!;
  vi.spyOn(clipped, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, -8, 400, PROMPT_HEIGHT));
  act(() => clipped.click());
  key('Enter');
  expect(onPick).not.toHaveBeenCalled();
  expect(selected()).toBeNull();
  showFiles([]);
  expect(container.textContent).toContain('No matching attachments.');
  key('Enter');
  expect(onPick).not.toHaveBeenCalled();
  showFiles(refreshed);
  query('#8');
  act(() => selected()!.click());
  expect(onPick).toHaveBeenCalledExactlyOnceWith('row-8', refreshed[7]);
});

it('keeps attachment navigation out of the existing fork and detached pickers', () => {
  show(40, { fork: true });
  expect(container.querySelector('.message-nav-modes')).toBeNull();
  show(40);
  expect(container.querySelector('.message-nav-modes')).toBeNull();
  showFiles([]);
  expect(container.querySelector('.message-nav-modes')).toBeNull();
});

it.each(['jump', 'detached', 'fork'])('clears %s in place without accepting the first option', mode => {
  const fork = mode === 'fork';
  if (mode === 'detached') {
    act(() => root.render(createElement(MessageNav, {
      rows: source, onPick, onDismiss, loaded: { partial: true },
    })));
  } else show(300, { fork });
  const initial = selected()?.textContent;
  expect(initial).toContain(fork ? 'Full session' : 'Prompt ');
  expect(action().getAttribute('aria-label')).toBe('Close message picker');
  query('initial');
  scroll(100 * PROMPT_HEIGHT);
  key('Tab');
  const clear = action();
  expect(clear.getAttribute('aria-label')).toBe(fork ? 'Clear prompt search' : 'Clear message search');
  expect(document.activeElement).toBe(clear);
  const repeat = new KeyboardEvent('keydown', { key: 'Enter', repeat: true, bubbles: true, cancelable: true });
  act(() => { clear.dispatchEvent(repeat); });
  expect(repeat.defaultPrevented).toBe(true);
  expect(field().value).toBe('initial');
  act(() => clear.click());
  expect(field().value).toBe('');
  expect(list().scrollTop).toBe(0);
  expect(selected()?.textContent).toBe(initial);
  expect(document.activeElement).toBe(field());
  key('Enter', { repeat: true });
  query('no matches');
  expect(selected()).toBeNull();
  act(() => action().click());
  expect(selected()?.textContent).toBe(initial);
  expect(onPick).not.toHaveBeenCalled();
  expect(onFull).not.toHaveBeenCalled();
  expect(onDismiss).not.toHaveBeenCalled();
  expect(action().getAttribute('aria-label')).toBe('Close message picker');
  act(() => action().click());
  expect(onDismiss).toHaveBeenCalledOnce();
});

it('clears only attachment search and restores the untouched prompt filter, caret and scroll', () => {
  showFiles();
  query('request');
  key('ArrowDown');
  field().setSelectionRange(1, 5, 'backward');
  scroll(128);
  switchView(1);
  query('Label-31.');
  expect(selected()?.title).toContain('Label-31.pdf');
  expect(action().getAttribute('aria-label')).toBe('Clear attachment search');
  act(() => action().click());
  expect(document.activeElement).toBe(field());
  expect(field().value).toBe('');
  expect(selected()?.title).toContain('Label-510.pdf');
  switchView(0);
  expect(field().value).toBe('request');
  expect([field().selectionStart, field().selectionEnd, field().selectionDirection]).toEqual([1, 5, 'backward']);
  expect(list().scrollTop).toBe(128);
  expect(selected()?.textContent).toContain('Request 509');
  expect(onPick).not.toHaveBeenCalled();
  expect(onDismiss).not.toHaveBeenCalled();
});

it('rejects cancelled or stale presses, composition and a covered fork search', () => {
  show(50, { fork: true });
  const pointer = (type: string) => act(() => {
    action().dispatchEvent(new MouseEvent(type, { bubbles: true, detail: 1 }));
  });
  query('request');
  pointer('pointerdown');
  query('initial');
  pointer('click');
  pointer('pointerdown');
  pointer('pointercancel');
  pointer('click');
  pointer('pointerdown');
  show(49, { fork: true });
  pointer('click');
  expect(field().value).toBe('initial');
  pointer('pointerdown');
  act(() => {
    field().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
    field().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
  });
  pointer('click');
  expect(field().value).toBe('initial');
  act(() => { field().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
  pointer('pointerdown');
  act(() => action().click());
  act(() => { field().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
  pointer('click');
  expect(field().value).toBe('initial');
  pointer('pointerdown');
  show(49, { fork: true, reviewing: true });
  act(() => action().click());
  show(49, { fork: true });
  pointer('click');
  expect(field().value).toBe('initial');
  pointer('pointerdown');
  pointer('click');
  expect(field().value).toBe('');
  expect(onPick).not.toHaveBeenCalled();
  expect(onDismiss).not.toHaveBeenCalled();
  expect(onFull).not.toHaveBeenCalled();
});

it.each([false, true])('follows real mouse movement without scrolling or stealing the filter caret (reading keys: %s)', readingKeys => {
  show(140, { readingKeys });
  query('request');
  field().setSelectionRange(1, 4, 'backward');
  const target = options()[2];
  const reveal = vi.fn();
  target.scrollIntoView = reveal;
  hover(target.querySelector('mark')!, 30);
  expect(selected()).toBe(target);
  expect(reveal).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(field());
  expect([field().selectionStart, field().selectionEnd, field().selectionDirection]).toEqual([1, 4, 'backward']);
  key('ArrowDown');
  hover(target, 30);
  expect(selected()).toBe(options()[3]);
  expect(onPick).not.toHaveBeenCalled();
  hover(target, 31);
  key('Enter');
  expect(onPick).toHaveBeenCalledExactlyOnceWith('row-138');
});

it('requires a new movement after wheel scrolling or replacing the pointed attachment', () => {
  showFiles();
  switchView(1);
  const target = options()[2];
  hover(target, 10);
  expect(selected()).toBe(target);
  const replacement = fileRows.map(row => ({ ...row, label: 'Updated file.pdf' }));
  showFiles(replacement);
  hover(target, 10);
  expect(selected()).toBeNull();
  act(() => { list().dispatchEvent(new WheelEvent('wheel', { bubbles: true, clientX: 26, clientY: 160 })); });
  hover(target, 26.8);
  key('Enter');
  expect(onPick).not.toHaveBeenCalled();
  hover(target, 27);
  key('Enter');
  expect(onPick).toHaveBeenCalledExactlyOnceWith('row-508', replacement[507]);
});

it.each(['key', 'scroll', 'move'])('distinguishes a parked mouse at opening from a first move (%s)', first => {
  show(60);
  const target = options()[2];
  act(() => {
    target.dispatchEvent(new PointerEvent('pointerover', {
      bubbles: true, pointerType: 'mouse', isPrimary: true, clientX: 18, clientY: 160,
    }));
  });
  if (first === 'key') key('PageDown');
  if (first === 'scroll') scroll(200);
  const beforeMove = selected();
  hover(options()[4], 74, { buttons: 1 });
  hover(options()[4], 75, { ctrlKey: true });
  hover(target, 18);
  expect(selected()).toBe(first === 'move' ? target : beforeMove);
  hover(target, 19);
  expect(selected()).toBe(target);
  expect(onPick).not.toHaveBeenCalled();
});

it('keeps composition, drags, clipped or hidden rows and non-primary pointers out of Fork', () => {
  show(150, { fork: true });
  const [full, target] = options();
  let x = 5;
  for (const init of [{ buttons: 1 }, { pointerType: 'touch' }, { isPrimary: false }, { shiftKey: true }]) {
    hover(target, x++, init);
    expect(selected()).toBe(full);
  }
  act(() => { field().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
  hover(target, 11);
  act(() => { field().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
  hover(target, 11);
  vi.spyOn(list(), 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 150, 400, height));
  vi.spyOn(target, 'getBoundingClientRect').mockReturnValueOnce(new DOMRect(0, 145, 400, PROMPT_HEIGHT))
    .mockReturnValue(new DOMRect(0, 151, 400, PROMPT_HEIGHT));
  hover(target, 12);
  list().hidden = true;
  hover(target, 13);
  list().hidden = false;
  show(150, { fork: true, reviewing: true });
  hover(target, 14);
  expect(selected()).toBe(full);
  show(150, { fork: true });
  hover(target, 15);
  expect(selected()).toBe(target);
  vi.spyOn(full, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 151, 400, PROMPT_HEIGHT));
  hover(full, 16);
  expect(selected()).toBe(full);
  hover(target, 17);
  expect(onPick).not.toHaveBeenCalled();
  expect(onFull).not.toHaveBeenCalled();
  key('Enter');
  expect(onPick).toHaveBeenCalledExactlyOnceWith('row-150');
});

it('refuses an ambiguous prompt even when the second copy is outside the virtual window', () => {
  const rows = source.slice(0, 150);
  rows[0] = { ...rows[148] };
  act(() => root.render(createElement(MessageNav, { rows, onPick, onDismiss })));
  hover(options()[1], 36);
  expect(selected()).toBe(options()[0]);
  expect(onPick).not.toHaveBeenCalled();
});

it('cancels the native blur only for a direct primary press on the available backdrop', () => {
  show(30, { fork: true });
  const backdrop = container.querySelector('.palette-backdrop')!;
  const down = (target = backdrop, button = 0) => {
    const event = new MouseEvent('mousedown', { bubbles: true, cancelable: true, button });
    act(() => { target.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  expect(down(field())).toBe(false);
  expect(down(backdrop, 2)).toBe(false);
  backdrop.setAttribute('inert', '');
  expect(down()).toBe(false);
  backdrop.removeAttribute('inert');
  show(30, { fork: true, reviewing: true });
  expect(down()).toBe(false);
  expect(onDismiss).not.toHaveBeenCalled();
  show(30, { fork: true });
  expect(down()).toBe(true);
  expect(onDismiss).toHaveBeenCalledOnce();
});

it.each([false, true])('keeps keyboard selection when WebKit reports the first move after scrolling (fork: %s)', fork => {
  const stop = observeMousePosition();
  try {
    hover(document.body, 32);
    hover(document.body, 52, { pointerType: 'touch' });
    hover(document.body, 54, { isPrimary: false });
    show(60, { fork });
    key('ArrowDown');
    key('PageDown');
    const row = selected();
    const target = options()[3];
    expect(row).not.toBeNull();
    expect(row).not.toBe(target);
    act(() => {
      target.dispatchEvent(new PointerEvent('pointerover', {
        bubbles: true, pointerType: 'mouse', isPrimary: true, clientX: 32, clientY: 160,
      }));
    });
    hover(target, 32);
    expect(selected()).toBe(row);
    hover(target, 33);
    expect(selected()).toBe(target);
    expect(onPick).not.toHaveBeenCalled();
  } finally {
    stop();
  }
  hover(document.body, 4);
  expect(mousePosition()).toBeNull();
});

it('allows a genuine first move immediately after opening under the keyboard', () => {
  const stop = observeMousePosition();
  try {
    act(() => { document.body.dispatchEvent(new WheelEvent('wheel', { bubbles: true, clientX: 42, clientY: 160 })); });
    show(60);
    const target = options()[3];
    hover(target, 43);
    expect(selected()).toBe(target);
    key('Enter');
    expect(onPick).toHaveBeenCalledExactlyOnceWith('row-57');
  } finally {
    stop();
  }
});
