// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { TurnCard } from '../components/TurnCard';
import { emptyTotals, type ReasoningBlock, type TextBlock, type TurnView } from '../lib/ledger';
import { appendLiveText, liveRun } from '../lib/liveText';
import { copyToClipboard } from '../lib/clipboard';

vi.mock('../lib/clipboard', () => ({ copyToClipboard: vi.fn(async () => true) }));

const seed: TextBlock = { kind: 'text', id: 'block', messageId: 'message', seq: 2, text: 'Hello ' };
const note: ReasoningBlock = { kind: 'reasoning', id: 'note', messageId: 'message', seq: 1, text: 'Inspect ' };
const noop = () => {};
const links = new Map();
let host: HTMLDivElement;
let root: Root;
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
  vi.mocked(copyToClipboard).mockClear();
});
afterEach(() => {
  document.getSelection()?.removeAllRanges();
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
});

function render(blocks: TurnView['blocks'], completed = false, count = 1) {
  const turn: TurnView = {
    id: 'turn', request: null, finishedAt: completed ? 2 : null, blocks, status: completed ? 'completed' : 'streaming', steps: 1,
    usage: emptyTotals(), tools: [], notices: [], startedAt: 1, sequence: 10,
  };
  act(() => root.render(createElement(StrictMode, {}, ...Array.from({ length: count }, (_, key) =>
    createElement(TurnCard, {
      key, turn, selectedCallId: null, sessionLinks: links, onSelectTool: noop,
      onForkHere: noop, onRewindHere: noop, onOpenSessionLink: noop, onQuote: noop,
    })))));
}

const all = (selector: string) => Array.from(host.querySelectorAll<HTMLElement>(selector));
const raw = (selector: string) => all(selector).map((el) => el.textContent);

it('shares append metadata across independent strict consumers and rejects forks or snapshot replacements', () => {
  const first = appendLiveText(seed, 'one');
  const run = liveRun(first);
  expect(run).toBeDefined();
  render([first], false, 2);
  expect(liveRun(first)).toBe(run);
  const nodes = all('.md-streaming').map((el) => el.firstChild);
  const skipped = appendLiveText(first, ' two');
  const latest = appendLiveText(skipped, ' three');
  // A batched/abandoned intermediate render need not commit the middle block.
  expect(liveRun(skipped)).toBeUndefined();
  expect(liveRun(latest)).toBe(run);
  render([latest], false, 2);
  expect(raw('.md-streaming')).toEqual([latest.text, latest.text]);
  all('.md-streaming').forEach((el, index) => expect(el.firstChild).toBe(nodes[index]));

  const fork = appendLiveText(first, ' divergent branch, longer than the latest');
  expect(liveRun(fork)).not.toBe(run);
  render([fork], false, 2);
  expect(raw('.md-streaming')).toEqual([fork.text, fork.text]);
  all('.md-streaming').forEach((el, index) => expect(el.firstChild).not.toBe(nodes[index]));
  const samePrefix = { ...fork, text: fork.text + ' extended' };
  expect(liveRun(samePrefix)).toBeUndefined();
  render([samePrefix]);
  expect(raw('.md-streaming')).toEqual([samePrefix.text]);
  const correction = { ...samePrefix, text: 'X' + samePrefix.text.slice(1) };
  render([correction]);
  expect(raw('.md-streaming')).toEqual([correction.text]);
  render([latest]);
  expect(raw('.md-streaming')).toEqual([latest.text]);
  expect(first).toEqual({ ...seed, text: 'Hello one' });
  expect(Object.getOwnPropertySymbols(latest)).toEqual([]);
});

it('preserves a live reasoning selection, keeps markup inert and copies only the latest prose on demand', async () => {
  const first = appendLiveText(note, '<script>');
  render([first]);
  expect(all('.turn-copy-button')).toHaveLength(0);
  const details = host.querySelector<HTMLDetailsElement>('details.reasoning')!;
  details.open = true;
  const node = all('.reasoning-body')[0].firstChild!;
  const selection = document.getSelection()!;
  selection.setBaseAndExtent(node, 7, node, 0);
  const latest = appendLiveText(first, '🍐 & </script>');
  render([latest]);
  expect(selection.toString()).toBe('Inspect');
  expect(selection.anchorOffset).toBe(7);
  expect(all('.reasoning-body')[0].firstChild).toBe(node);
  expect(raw('.reasoning-body')).toEqual([latest.text]);
  expect(details.open).toBe(true);
  expect(host.querySelector('script')).toBeNull();

  const tail = { ...seed, id: 'tail', seq: 4, text: 'Another answer' };
  const intermediate = { ...note, id: 'later', seq: 3, text: 'Private note' };
  render([latest, seed, intermediate, tail]);
  const growth = appendLiveText(tail, ' **now**');
  render([latest, seed, intermediate, growth], true);
  expect(selection.toString()).toBe('Inspect');
  await act(async () => all('.turn-copy-button')[0].click());
  expect(copyToClipboard).toHaveBeenCalledExactlyOnceWith(seed.text + '\n\n' + growth.text, expect.any(Function), expect.any(HTMLElement), { exact: true });

  const replacement = { ...latest, text: 'Corrected reasoning with a different prefix' };
  render([replacement]);
  expect(raw('.reasoning-body')).toEqual([replacement.text]);
  expect(all('.reasoning-body')[0].firstChild).not.toBe(node);
  expect(selection.toString()).toBe('');
});
