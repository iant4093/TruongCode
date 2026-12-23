// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { readSidebarPlace, restoreSidebarPlace } from '../lib/sidebarAnchor';

let list: HTMLElement;
let rows: HTMLElement[];
let positions: number[];
let scale: number;
let top: number;
const clicks = vi.fn();
const owner = (index: number) => JSON.stringify(['/a', 'id-' + index, 1, null]);
function makeRow(index: number) {
  const row = list.appendChild(document.createElement('div'));
  row.className = 'session-row-wrap';
  row.dataset.sessionOwner = owner(index);
  const button = row.appendChild(document.createElement('button'));
  button.dataset.sessionId = 'id-' + index;
  button.addEventListener('click', () => clicks());
  row.getBoundingClientRect = () => new DOMRect(0, scale * (positions[index] - top), 200, scale * 36);
  return row;
}
const button = (index: number) => rows[index].querySelector('button')!;
const sample = () => {
  const place = readSidebarPlace(list);
  expect(place).toBeTruthy();
  return place!;
};
const elementFromPoint = Object.getOwnPropertyDescriptor(document, 'elementFromPoint');
beforeEach(() => {
  clicks.mockClear();
  top = 200;
  scale = 1;
  positions = Array.from({ length: 5 }, (_, i) => top + i * 40);
  list = document.body.appendChild(document.createElement('div'));
  Object.defineProperties(list, {
    offsetHeight: { value: 200 }, clientHeight: { value: 200 }, scrollHeight: { value: 5000 },
    scrollTop: { get: () => top, set: (value: number) => { top = value; }, configurable: true },
  });
  list.getBoundingClientRect = () => new DOMRect(0, 0, 200, scale * 200);
  rows = positions.map((_, i) => makeRow(i));
  Object.defineProperty(document, 'elementFromPoint', {
    value: vi.fn((_x: number, y: number) => button(Math.floor(y / scale / 40))), configurable: true,
  });
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
});
afterEach(() => {
  expect(clicks).not.toHaveBeenCalled();
  list.remove();
  if (elementFromPoint) Object.defineProperty(document, 'elementFromPoint', elementFromPoint);
  else Reflect.deleteProperty(document, 'elementFromPoint');
  vi.restoreAllMocks();
});

it('keeps the viewport near the same rows when a middle row jumps to newest', () => {
  const place = sample();
  expect(document.elementFromPoint).toHaveBeenCalledTimes(5);
  positions = [240, 280, 0, 360, 400];
  restoreSidebarPlace(place, true);
  expect(top).toBe(240);
  expect(document.activeElement).toBe(document.body);
  top = 0;
  expect(readSidebarPlace(list)).toBeNull();
});

it('prioritizes visible hover, leaves offscreen focus alone and clamps near the top', () => {
  positions[0] = -1000;
  button(0).focus();
  vi.spyOn(list, 'querySelector').mockReturnValue(rows[2]);
  const place = sample();
  positions[2] = 18;
  restoreSidebarPlace(place, true);
  expect(top).toBe(0);
  expect(document.activeElement).toBe(button(0));
});

it.each([0.9, 1, 1.1, 1.2])('preserves a fractional offset over repeated updates at zoom %s', zoom => {
  scale = zoom;
  button(2).focus();
  const original = rows[2].getBoundingClientRect().top;
  // WebKit rounds down to a device pixel, then again in layout coordinates.
  Object.defineProperty(list, 'scrollTop', { set: (value: number) => {
    top = scale < 1 ? Math.floor(Math.floor(value * scale) / scale) : Math.floor(value);
  } });
  for (let i = 0; i < 48; i++) {
    const place = sample();
    positions[2] += 42.515625;
    restoreSidebarPlace(place, true);
    expect(Math.abs(rows[2].getBoundingClientRect().top - original)).toBeLessThan(2);
  }
});

it('ignores an inactive list, obscured control or ambiguous replacement', () => {
  list.setAttribute('data-pin-dragging', 'move');
  expect(readSidebarPlace(list)).toBeNull();
  list.removeAttribute('data-pin-dragging');
  button(2).focus();
  const place = sample();
  rows[2].remove();
  rows[2] = makeRow(2);
  const duplicate = makeRow(2);
  positions[2] += 64;
  restoreSidebarPlace(place, true);
  expect(top).toBe(200);
  expect(document.activeElement).toBe(document.body);
  duplicate.remove();
  rows[2].hidden = true;
  restoreSidebarPlace(place, true);
  expect(top).toBe(200);
  rows[2].hidden = false;
  const modal = document.body.appendChild(document.createElement('div'));
  modal.setAttribute('aria-modal', 'true');
  restoreSidebarPlace(place, true);
  expect(document.activeElement).toBe(document.body);
  modal.remove();
});

it('never takes focus back from an editor or an unrelated session', () => {
  button(2).focus();
  const place = sample();
  rows[2].remove();
  rows[2] = makeRow(2);
  const other = document.body.appendChild(document.createElement('textarea'));
  other.focus();
  restoreSidebarPlace(place, true);
  expect(document.activeElement).toBe(other);
  other.remove();
  rows[2].dataset.sessionOwner = JSON.stringify(['/other', 'id-2', 1, null]);
  restoreSidebarPlace(place, true);
  expect(document.activeElement).toBe(document.body);
});
