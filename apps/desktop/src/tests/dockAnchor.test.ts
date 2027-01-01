// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import { captureDockAnchor } from '../lib/dockAnchor';

afterEach(() => {
  document.body.replaceChildren();
  vi.restoreAllMocks();
});

function transcript() {
  document.body.innerHTML = `
    <div class="workbench-shell">
      <div class="workbench-scroll"><div class="transcript-content"><div class="turns">
        <div class="turn" data-turn-id="shown"><div class="turn-response">Still reading</div></div>
      </div></div></div>
    </div>`;
  const log = document.querySelector<HTMLElement>('.workbench-scroll')!;
  const turn = log.querySelector<HTMLElement>('.turn')!;
  const section = log.querySelector<HTMLElement>('.turn-response')!;
  const node = section.firstChild as Text;
  const geometry = { section: 480, line: 514 };
  log.scrollTop = 980;
  Object.defineProperties(log, {
    clientHeight: { value: 300 }, clientWidth: { value: 400 }, scrollHeight: { value: 2400 },
  });
  log.getBoundingClientRect = () => new DOMRect(0, 100, 480, 360);
  const top = () => 100 + (geometry.section - log.scrollTop) * 1.2;
  turn.getBoundingClientRect = section.getBoundingClientRect = () => new DOMRect(0, top(), 480, 1400);
  const margin = { playState: 'running', transitionProperty: 'margin-right', playbackRate: 1, finish: vi.fn() };
  const other = { ...margin, transitionProperty: 'opacity', finish: vi.fn() };
  Object.defineProperty(log.parentElement, 'getAnimations', { value: () => [other, margin] });
  return { log, turn, node, geometry, margin, other, top };
}

it.each(['standard', 'webkit'])('keeps the same character on a wrapped, scaled line using the %s caret', method => {
  const { log, node, geometry, margin, other, top } = transcript();
  const caret = document.createRange();
  caret.setStart(node, 7);
  caret.collapse(true);
  const selection = document.getSelection()!;
  selection.setBaseAndExtent(node, 6, node, 2);
  const range = document.createRange();
  range.getBoundingClientRect = () => new DOMRect(240, top() + geometry.line * 1.2, 10, 18);
  vi.spyOn(document, 'createRange').mockReturnValue(range);
  const name = method === 'webkit' ? 'caretRangeFromPoint' : 'caretPositionFromPoint';
  const descriptor = Object.getOwnPropertyDescriptor(document, name);
  Object.defineProperty(document, name, { configurable: true, value: () =>
    method === 'webkit' ? caret : { offsetNode: node, offset: 7 } });
  try {
    const restore = captureDockAnchor(log)!;
    expect(range.startOffset).toBe(7);
    geometry.section = 620;
    geometry.line += 270;
    log.scrollTop = 2100; // the browser clamped to the end during reflow
    restore();
    expect(log.scrollTop).toBeCloseTo(1390);
    expect(selection.toString()).toBe('ill ');
    expect(selection.anchorOffset).toBe(6);
    expect(margin.finish).toHaveBeenCalledTimes(1);
    expect(other.finish).not.toHaveBeenCalled();
    const stale = captureDockAnchor(log)!;
    node.data = 'Replacement text';
    log.scrollTop = 540;
    stale();
    expect(log.scrollTop).toBe(540);
    expect(margin.finish).toHaveBeenCalledTimes(1);
  } finally {
    if (descriptor) Object.defineProperty(document, name, descriptor);
    else Reflect.deleteProperty(document, name);
  }
});

it('uses the displayed section without caret support and leaves the next reader movement alone', () => {
  const { log, geometry } = transcript();
  const restore = captureDockAnchor(log)!;
  geometry.section = 320;
  log.scrollTop = 2100;
  restore();
  expect(log.scrollTop).toBe(820);
  log.scrollTop = 240;
  expect(log.scrollTop).toBe(240);
});

it.each(['turn', 'identity', 'log'] as const)('drops stale %s geometry before completing a transition', change => {
  const { log, turn, margin } = transcript();
  const restore = captureDockAnchor(log)!;
  if (change === 'turn') turn.replaceWith(turn.cloneNode(true));
  if (change === 'identity') turn.dataset.turnId = 'replacement';
  if (change === 'log') log.remove();
  log.scrollTop = 2100;
  restore();
  expect(log.scrollTop).toBe(2100);
  expect(margin.finish).not.toHaveBeenCalled();
});
