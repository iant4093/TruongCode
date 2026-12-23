// @vitest-environment jsdom
import { afterEach, expect, it } from 'vitest';
import { captureFindPosition, restoreFindPosition } from '../lib/findPosition';

afterEach(() => document.body.replaceChildren());

function transcript(zoom = 1) {
  const scroller = document.createElement('div');
  scroller.innerHTML = '<div class="transcript-content"><div class="turns">' +
    Array.from({ length: 8 }, (_, index) => '<article data-turn-id="row-' + index + '">' +
      '<div class="turn-request-row"></div><div class="turn-response">Saved answer</div></article>').join('') +
    '</div></div>';
  document.body.appendChild(scroller);
  let request = 240;
  const stride = () => request + 176;
  const rows = Array.from(scroller.querySelectorAll<HTMLElement>('[data-turn-id]'));
  const bounds = (y: number, height: number) =>
    new DOMRect(20, 90 + (y - scroller.scrollTop) * zoom, 287.4 * zoom, height * zoom);
  Object.defineProperties(scroller, {
    clientHeight: { value: 440 }, clientWidth: { value: 287 }, currentCSSZoom: { value: zoom },
    scrollHeight: { get: () => stride() * rows.length + 32 },
  });
  scroller.getBoundingClientRect = () => bounds(scroller.scrollTop, 440);
  rows.forEach((row, i) => {
    const top = () => stride() * i + 32;
    row.getBoundingClientRect = () => bounds(top(), request + 160);
    row.querySelector('.turn-request-row')!.getBoundingClientRect = () => bounds(top(), request);
    row.querySelector('.turn-response')!.getBoundingClientRect = () => bounds(top() + request, 160);
  });
  return {
    scroller, rows,
    size: (height: number) => { request = height; },
    top: (index: number) => stride() * index + 32,
  };
}

it.each([0.9, 1, 1.1, 1.2])('compensates once for earlier folds at %s zoom', (zoom) => {
  const { scroller, size, top } = transcript(zoom);
  scroller.scrollTop = top(4) - 16;
  const current = captureFindPosition(scroller, false)!;
  expect(current.turnId).toBe('row-4');
  size(720);
  expect(restoreFindPosition(scroller, current)).toBe(true);
  expect(scroller.scrollTop).toBeCloseTo(top(4) - 16);
  // Chromium may already have compensated for some or all of the delta.
  size(600);
  scroller.scrollTop = top(4) - 16;
  expect(restoreFindPosition(scroller, current)).toBe(true);
  expect(scroller.scrollTop).toBeCloseTo(top(4) - 16);
});

it('anchors a visible reply after its own prompt shrinks, keeping the selection intact', () => {
  const { scroller, rows, size, top } = transcript(1.2);
  size(720);
  scroller.scrollTop = top(3) + 520;
  const reply = rows[3]!.querySelector<HTMLElement>('.turn-response')!;
  const selection = window.getSelection()!;
  selection.selectAllChildren(reply);
  const current = captureFindPosition(scroller, false, {
    index: 0, top: top(3) + 740, left: 0, width: 32, height: 16,
  })!;
  expect(current.section).toBe(reply);
  size(240);
  expect(restoreFindPosition(scroller, current)).toBe(true);
  expect(scroller.scrollTop).toBeCloseTo(top(3) + 40);
  expect(selection.toString()).toBe('Saved answer');
});

it('shows the request when its hit folds away and honors a reader who scrolled away', () => {
  const { scroller, size, top } = transcript();
  size(720);
  const hit = { index: 0, top: top(2) + 679, left: 12, width: 50, height: 18 };
  scroller.scrollTop = top(2) + 400;
  const hidden = captureFindPosition(scroller, false, hit)!;
  size(240);
  expect(restoreFindPosition(scroller, hidden)).toBe(true);
  expect(scroller.scrollTop).toBeCloseTo(top(2) - 16);
  size(720);
  scroller.scrollTop = top(5) + 80;
  const manual = captureFindPosition(scroller, false, hit)!;
  expect(manual.turnId).toBe('row-5');
  size(240);
  expect(restoreFindPosition(scroller, manual)).toBe(true);
  expect(scroller.scrollTop).toBeCloseTo(top(5) + 80);
});

it('preserves end-follow mode and rejects detached, reused or replaced nodes', () => {
  const { scroller, rows, size } = transcript();
  scroller.scrollTop = scroller.scrollHeight - scroller.clientHeight;
  const latest = captureFindPosition(scroller, true)!;
  size(720);
  expect(restoreFindPosition(scroller, latest)).toBe(true);
  expect(scroller.scrollTop).toBe(scroller.scrollHeight - scroller.clientHeight);
  const top = scroller.scrollTop;
  expect(restoreFindPosition(transcript().scroller, latest)).toBe(false);
  latest.turn.dataset.turnId = 'replacement';
  expect(restoreFindPosition(scroller, latest)).toBe(false);
  latest.turn.dataset.turnId = latest.turnId;
  rows[0]!.append(latest.section);
  expect(restoreFindPosition(scroller, latest)).toBe(false);
  scroller.remove();
  expect(restoreFindPosition(scroller, latest)).toBe(false);
  expect(captureFindPosition(scroller, false)).toBeNull();
  expect(scroller.scrollTop).toBe(top);
});
