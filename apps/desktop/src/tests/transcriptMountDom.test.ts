// @vitest-environment jsdom
import { act, createElement, createRef } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { TranscriptTurns } from '../components/TurnCard';
import { createTurn, type TurnView } from '../lib/ledger';
import { MIN_STAGED_TURNS } from '../lib/transcriptMount';

let root: Root;
let log: HTMLDivElement;
const controller = createRef<TranscriptTurns>();
const frames = new Map<number, FrameRequestCallback>();
const chat = (size = MIN_STAGED_TURNS + 32) =>
  Array.from({ length: size }, (_, i) => createTurn('turn-' + i, null, i));
const list = () => log.querySelector<HTMLElement>('.turns')!;
const count = () => list().children.length;
const gap = () => log.scrollHeight - log.clientHeight - log.scrollTop;
const frame = () => {
  const callbacks = [...frames.values()];
  frames.clear();
  act(() => callbacks.forEach(run => run(0)));
};

function render(turns: TurnView[], options: { owner?: number; eligible?: boolean; following?: boolean; finding?: boolean } = {}) {
  const { owner = 1, eligible = true, following = true, finding = false } = options;
  const children = turns.map(turn => createElement('article', {
    key: turn.id, 'data-turn-id': turn.id, tabIndex: 0,
    ref: (node: HTMLElement | null) => {
      if (node) node.getBoundingClientRect = () => new DOMRect(
        0, Array.from(list().children).indexOf(node) * 48 - log.scrollTop, 680, 48,
      );
    },
  }, String(owner) + ' ' + turn.id));
  act(() => root.render(createElement(TranscriptTurns, {
    key: owner, ref: controller, stage: eligible ? turns : undefined,
    following, scroller: { current: log }, finding, children,
  })));
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  let token = 0;
  vi.stubGlobal('requestAnimationFrame', (fn: FrameRequestCallback) => {
    frames.set(++token, fn);
    return token;
  });
  vi.stubGlobal('cancelAnimationFrame', (id: number) => frames.delete(id));
  log = document.createElement('div');
  document.body.appendChild(log);
  const content = document.createElement('div');
  content.className = 'transcript-content';
  log.appendChild(content);
  Object.defineProperties(log, {
    scrollHeight: { configurable: true, get: () => count() * 48 },
    clientHeight: { value: 240 },
  });
  log.getBoundingClientRect = () => new DOMRect(0, 0, 680, 240);
  root = createRoot(content);
});

afterEach(() => {
  act(() => root.unmount());
  expect(frames.size).toBe(0);
  log.remove();
  document.getSelection()?.removeAllRanges();
  vi.unstubAllGlobals();
});

it('leaves short histories, remembered readers, explicit destinations and unavailable frame scheduling eager', () => {
  const turns = chat();
  render(turns.slice(0, MIN_STAGED_TURNS - 1));
  expect(count()).toBe(MIN_STAGED_TURNS - 1);
  render(turns);
  expect(count()).toBe(turns.length);
  render(turns, { owner: 2, eligible: false });
  expect(count()).toBe(turns.length);
  render(turns, { owner: 3, following: false });
  expect(count()).toBe(turns.length);
  render(turns, { owner: 4, finding: true });
  expect(count()).toBe(turns.length);
  vi.stubGlobal('requestAnimationFrame', undefined);
  render(turns, { owner: 5 });
  expect(count()).toBe(turns.length);
  expect(frames.size).toBe(0);
});

it.each([0, 1, 8, 55, 208])('preserves the same selected node and reader gap of %i through each prepend', distance => {
  const turns = chat();
  render(turns);
  expect(count()).toBe(32);
  expect(list().dataset.turnStart).toBe(String(turns.length - 32));
  expect(list().getAttribute('aria-busy')).toBe('true');
  const row = list().children.item(distance ? 24 : 30) as HTMLElement;
  row.focus();
  const text = row.firstChild!;
  document.getSelection()!.setBaseAndExtent(text, 5, text, 1);
  log.scrollTop = log.scrollHeight - log.clientHeight - distance;
  const top = row.getBoundingClientRect().top;
  frame();
  expect(count()).toBe(32);
  for (let i = 0; i < 12 && count() < turns.length; i++) {
    const before = count();
    frame();
    expect(count()).toBeGreaterThan(before);
    expect(count() - before).toBeLessThanOrEqual(128);
    expect(row.getBoundingClientRect().top).toBe(top);
    expect(gap()).toBe(distance);
    expect(document.activeElement).toBe(row);
    expect(document.getSelection()!.anchorNode).toBe(text);
    expect(document.getSelection()!.anchorOffset).toBe(5);
    expect(document.getSelection()!.focusOffset).toBe(1);
  }
  expect(count()).toBe(turns.length);
  expect(list().hasAttribute('aria-busy')).toBe(false);
  expect(list().hasAttribute('data-turn-start')).toBe(false);
  expect(frames.size).toBe(0);
});

it('suppresses only a matching next resize after preserving a small native scroll', () => {
  render(chat(520));
  log.scrollTop = log.scrollHeight - log.clientHeight - 12;
  const controllerView = controller.current!;
  expect(controllerView.takeAnchoredResize(log)).toBe(false);
  frame();
  frame();
  expect(gap()).toBe(12);
  expect(controllerView.takeAnchoredResize(log)).toBe(true);
  expect(controllerView.takeAnchoredResize(log)).toBe(false);
  frame();
  expect(gap()).toBe(12);
  Object.defineProperty(log, 'scrollHeight', { value: log.scrollHeight + 32 });
  expect(controllerView.takeAnchoredResize(log)).toBe(false);
});

it('includes new live rows without hiding another card, then completes once for Find', () => {
  const turns = chat();
  render(turns);
  const previous = list().lastElementChild;
  const live = [...turns, createTurn('live', null, null)];
  render(live);
  expect(count()).toBe(33);
  expect(list().lastElementChild?.previousElementSibling).toBe(previous);
  expect(list().lastElementChild?.textContent).toBe('1 live');
  render(live, { finding: true });
  expect(count()).toBe(live.length);
  expect(frames.size).toBe(0);
  render(live);
  expect(count()).toBe(live.length);
  expect(list().lastElementChild?.previousElementSibling).toBe(previous);
});

it('finishes synchronously for DOM navigation and never restarts on subsequent edits', () => {
  const turns = chat();
  render(turns);
  const tail = list().lastElementChild;
  act(() => {
    controller.current!.finish();
    expect(count()).toBe(turns.length);
    expect(list().firstElementChild?.textContent).toBe('1 turn-0');
  });
  expect(frames.size).toBe(0);
  render(turns);
  expect(list().lastElementChild).toBe(tail);
  expect(count()).toBe(turns.length);
});

it('commits the entire history once in an eager view, preserving the paused reader', () => {
  const turns = chat(520);
  render(turns, { eligible: false });
  expect(count()).toBe(520);
  const visible = list().children.item(510)!;
  log.scrollTop = log.scrollHeight - log.clientHeight - 240;
  const before = visible.getBoundingClientRect().top;
  frame();
  expect(count()).toBe(520);
  frame();
  expect(count()).toBe(520);
  expect(list().children.item(510)).toBe(visible);
  expect(visible.getBoundingClientRect().top).toBe(before);
  expect(gap()).toBe(240);
  expect(frames.size).toBe(0);
});

it('yields frames to typing but cannot starve earlier turns under continuous input', () => {
  const turns = chat();
  render(turns);
  frame();
  for (let i = 0; i < 4; i++) {
    controller.current!.yieldToInput();
    frame();
    expect(count()).toBe(32);
  }
  controller.current!.yieldToInput();
  frame();
  expect(count()).toBeGreaterThan(32);
  for (let i = 0; i < 20 && count() < turns.length; i++) {
    controller.current!.yieldToInput();
    frame();
  }
  expect(count()).toBe(turns.length);
  expect(frames.size).toBe(0);
});

it('retires callbacks on replacement, replay and rewind without leaking rows to another owner', () => {
  const turns = chat();
  render(turns);
  const first = [...frames.values()][0]!;
  frame();
  const deferred = [...frames.values()][0]!;
  expect(frames.size).toBe(1);
  const old = list();
  render(turns, { owner: 2 });
  expect(old.isConnected).toBe(false);
  act(() => { first(0); deferred(0); });
  expect(frames.size).toBe(1);
  frame();
  expect(count()).toBe(32);
  expect(list().lastElementChild?.textContent).toBe('2 turn-' + (turns.length - 1));
  render(chat(), { owner: 2 });
  expect(frames.size).toBe(0);
  expect(count()).toBe(turns.length);
  render(turns, { owner: 3 });
  expect(count()).toBe(32);
  render(turns.slice(0, -1), { owner: 3 });
  expect(count()).toBe(turns.length - 1);
  expect(frames.size).toBe(0);
});
