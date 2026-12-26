// @vitest-environment jsdom
import { act, createElement as h } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ReviewOverview } from '../components/ReviewOverview';
import { measureOverview } from '../lib/reviewOverview';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

let pane: HTMLElement;
let root: Root;
const path = 'src/预览 view.rs';
const rail = () => pane.querySelector<HTMLElement>('[data-review-overview]')!;
const all = (kind: string) => pane.querySelectorAll('[data-kind="' + kind + '"]');
function render(options: { count?: number; comments?: boolean; disabled?: boolean; truncated?: boolean } = {}) {
  const lines = Array.from({ length: options.count ?? 50 }, (_, index) => {
    const kind = index === 2 ? 'remove' : index === 3 || index === 17 ? 'add' : 'context';
    return h('div', {
      key: index, className: 'diff-line diff-line-' + kind + (index === 16 ? ' has-review-comments' : ''),
      'data-review-anchor': String(index), 'data-review-hit': index === 12 ? 'current' : index === 42 ? 'match' : undefined,
    }, 'code ' + index);
  });
  act(() => root.render([
    h(ReviewOverview, { key: 'rail', revision: Symbol(), path,
      truncated: !!options.truncated, comments: options.comments ?? true, disabled: !!options.disabled }),
    h('div', { key: 'head', className: 'review-diff-head' }, 'Header'),
    h('div', { key: 'diff', id: 'review-diff-body', className: 'review-diff' },
      h('div', { className: 'review-diff-view' }, lines)),
  ]));
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  pane = document.createElement('div');
  pane.dataset.reviewPath = path;
  pane.style.overflowY = 'auto';
  document.body.append(pane);
  root = createRoot(pane);
  Object.defineProperties(pane, {
    offsetWidth: { value: 480 }, clientWidth: { value: 472, configurable: true },
    clientHeight: { value: 200 }, scrollHeight: { value: 1000, configurable: true },
  });
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    const row = this.dataset.reviewAnchor;
    if (row) return new DOMRect(0, (Number(row) * 20 - pane.scrollTop) * 1.25, 560, 25);
    return new DOMRect(0, 0, 600, 250);
  });
});
afterEach(() => {
  act(() => root.unmount());
  expect(pane.style.getPropertyValue('--review-scrollbar-width')).toBe('');
  pane.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  expect(invoke).not.toHaveBeenCalled();
});

function key(key: string, options: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...options });
  act(() => { rail().dispatchEvent(event); });
  return event.defaultPrevented;
}

function pointer(type: string, clientY: number, pointerId = 5, target: Element = rail()) {
  const event = new PointerEvent(type, { bubbles: true, cancelable: true, isPrimary: true,
    pointerId, clientY, button: 0, buttons: 1 });
  act(() => { target.dispatchEvent(event); });
  return event.defaultPrevented;
}

function capture() {
  const node = rail();
  node.setPointerCapture = vi.fn();
  node.hasPointerCapture = vi.fn(() => true);
  node.releasePointerCapture = vi.fn();
  return node;
}

it('reflects the displayed file only, labels truncation and omits hidden comment ticks', () => {
  render({ truncated: true });
  expect(rail().getAttribute('aria-label')).toContain('Truncated diff');
  expect(rail().getAttribute('aria-controls')).toBe('review-diff-body');
  expect(rail().closest('[data-quote-ignore]')).toBeTruthy();
  expect(rail().textContent).toBe('');
  expect(pane.style.getPropertyValue('--review-scrollbar-width')).toBe('8px');
  for (const kind of ['mixed', 'add', 'comment', 'current', 'match']) expect(all(kind)).toHaveLength(1);
  render({ comments: false });
  expect(all('comment')).toHaveLength(0);
  expect(all('current')).toHaveLength(1);
  expect(pane.textContent).toContain('code 49');
});

it('does not duplicate navigation on tiny, short, narrow or non-overflowing panes', () => {
  render({ count: 23 });
  expect(rail()).toBeNull();
  pane.style.overflowY = 'visible';
  render();
  expect(rail()).toBeNull();
  pane.style.overflowY = 'auto';
  Object.defineProperty(pane, 'clientWidth', { value: 239 });
  expect(measureOverview(pane, true)).toBeNull();
  Object.defineProperty(pane, 'clientWidth', { value: 500 });
  Object.defineProperty(pane, 'scrollHeight', { value: 201 });
  expect(measureOverview(pane, true)).toBeNull();
});

it('navigates focused change bands at 125% scale and follows ordinary scrolling without measuring rows again', () => {
  render();
  const bar = rail();
  expect(key('End')).toBe(false);
  bar.focus();
  expect(key('ArrowDown')).toBe(true);
  expect(pane.scrollTop).toBe(40);
  expect(key('ArrowDown')).toBe(true);
  expect(pane.scrollTop).toBe(340);
  expect(key('End', { ctrlKey: true })).toBe(false);
  expect(key('End', { isComposing: true })).toBe(false);
  expect(pane.scrollTop).toBe(340);
  expect(key('End')).toBe(true);
  expect(pane.scrollTop).toBe(800);
  const measure = vi.mocked(HTMLElement.prototype.getBoundingClientRect);
  measure.mockClear();
  pane.dispatchEvent(new Event('scroll'));
  expect(measure).not.toHaveBeenCalled();
  expect(bar.getAttribute('aria-valuenow')).toBe('100');
  expect(bar.querySelector<HTMLElement>('.review-overview-thumb')!.style.transform).toBe('translateY(160px)');
  expect(document.activeElement).toBe(bar);
});

it('captures a single drag, scrubs outside the rail, cancels on Escape and revokes stale destinations', () => {
  render();
  const node = capture();
  expect(pointer('pointerdown', 125)).toBe(true);
  expect(pane.scrollTop).toBe(400);
  expect(node.setPointerCapture).toHaveBeenCalledWith(5);
  pointer('pointerup', 10, 7);
  pointer('pointermove', 240, 7);
  expect(pane.scrollTop).toBe(400);
  pointer('pointermove', 300);
  expect(pane.scrollTop).toBe(800);
  expect(key('Escape')).toBe(true);
  expect(node.releasePointerCapture).toHaveBeenCalledWith(5);
  pointer('pointermove', 5);
  expect(pane.scrollTop).toBe(800);
  expect(key('Escape')).toBe(false);
  pointer('pointerdown', 125);
  render();
  pointer('pointermove', 5);
  expect(pane.scrollTop).toBe(400);
  pane.dataset.reviewPath = 'other.rs';
  expect(pointer('pointerdown', 20)).toBe(false);
  expect(pane.scrollTop).toBe(400);
});

it('centers an exact tick and ignores blocked, hidden, unfocused and disabled owners', () => {
  render();
  capture();
  pointer('pointerdown', 105, 5, all('comment')[0]);
  expect(pane.scrollTop).toBe(220);
  window.dispatchEvent(new Event('blur'));
  pointer('pointermove', 5);
  expect(pane.scrollTop).toBe(220);
  pane.setAttribute('inert', '');
  expect(key('End')).toBe(false);
  pane.removeAttribute('inert');
  const dialog = document.createElement('div');
  dialog.setAttribute('aria-modal', 'true');
  document.body.append(dialog);
  expect(pointer('pointerdown', 20)).toBe(false);
  dialog.remove();
  vi.mocked(document.hasFocus).mockReturnValueOnce(false);
  expect(key('End')).toBe(false);
  render({ disabled: true });
  expect(rail().getAttribute('aria-disabled')).toBe('true');
  expect(rail().tabIndex).toBe(-1);
  expect(pointer('pointerdown', 20)).toBe(false);
  expect(pane.scrollTop).toBe(220);
});
