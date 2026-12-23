// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { TurnCard } from '../components/TurnCard';
import { createTurn, type TurnView } from '../lib/ledger';
import type { DisclosureControls } from '../lib/timelineDisclosure';
import { COMPACT, DETAIL_PRESETS, type TimelineDetail } from '../lib/timelineDetail';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
let root: Root;
let container: HTMLDivElement;
let turn: TurnView;
beforeEach(() => {
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  turn = createTurn('one', null, 0);
  turn.status = 'completed';
  turn.blocks = [
    { kind: 'reasoning', id: 'r', seq: 1, messageId: 'm', text: 'Visible reasoning' },
    { kind: 'text', id: 'a', seq: 2, messageId: 'm', text: 'Progress text' },
    { kind: 'text', id: 'b', seq: 5, messageId: 'n', text: 'Final answer' },
  ];
  turn.tools = ['bash', 'todowrite'].map((name, i) => ({
    name, callId: name, messageId: 'm', arguments: {}, argumentsText: '', status: 'completed',
    progress: '', output: i ? 'NEVER_SHOWN' : 'Command output', isError: false,
    images: [], truncated: false, diff: null, durationMs: 1, startedAt: 0, finishedAt: 1, seq: i + 3,
  }));
  turn.notices = [{ id: 'n', kind: 'success', text: 'Routine status' }];
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
});
const render = (detail: TimelineDetail, revealPrompts = false, disclosures?: DisclosureControls) => act(() => {
  root.render(createElement(TurnCard, {
    turn, detail, revealPrompts, disclosures, onSelectTool: vi.fn(), selectedCallId: null,
    onForkHere: vi.fn(), onRewindHere: vi.fn(), sessionLinks: new Map(), onQuote: vi.fn(), onOpenSessionLink: vi.fn(),
  }));
});
const get = (selector: string) => container.querySelector<HTMLElement>(selector)!;
const click = (selector: string) => act(() => get(selector).click());

it('keeps explicit disclosures during stream updates without revealing hidden task rows', () => {
  const all = DETAIL_PRESETS[0].values;
  render(all);
  expect(get('.tool-preview-pre').textContent).toContain('Command output');
  expect(get('.reasoning').hasAttribute('open')).toBe(true);
  expect(container.textContent).not.toContain('NEVER_SHOWN');
  click('.reasoning summary');
  click('[aria-label="Hide bash output preview"]');
  turn = { ...turn, status: 'streaming', blocks: [...turn.blocks] };
  render(all);
  expect(get('.tool-preview-pre')).toBeNull();
  expect(get('.reasoning').hasAttribute('open')).toBe(false);
  click('.tool-summary-toggle');
  render(all);
  expect(get('.tool-steps')).toBeNull();
  expect(get('.turn-activity-toggle')).toBeNull();
});

it('reveals one turn at a time and recovers hidden progress for Find without hiding a final answer', () => {
  const minimal = { ...DETAIL_PRESETS[4].values, timelineCommentary: 'hidden' as const };
  render(minimal);
  expect(container.textContent).toContain('Final answer');
  for (const value of ['Visible reasoning', 'Progress text', 'Routine status', 'NEVER_SHOWN']) {
    expect(container.textContent).not.toContain(value);
  }
  expect(get('.tool-timeline')).toBeNull();
  expect(get('.turn-activity-toggle').textContent).toContain('(4)');
  click('.turn-activity-toggle');
  expect(get('.tool-timeline')).toBeTruthy();
  expect(container.textContent).toContain('Routine status');
  expect(container.textContent).toContain('Progress text');
  expect(container.textContent).not.toContain('NEVER_SHOWN');
  click('.turn-activity-toggle');
  render(minimal, true);
  expect(get('[data-find-message-id="m"]').textContent).toContain('Progress text');
  expect(get('.reasoning')).toBeNull();
  render({ ...COMPACT, timelineNotices: 'grouped', timelineCommentary: 'grouped' });
  expect(get('.turn-notices details summary').textContent).toBe('1 notice');
  expect(get('.turn-feed details.turn-progress-message summary').textContent).toBe('Progress message');
  turn = { ...turn, notices: [...turn.notices, { kind: 'error', id: 'alert', text: 'Action needed' }] };
  render(minimal);
  expect(get('.turn-notices').textContent).toContain('Action needed');
});

it('keeps an output preview with its own call when Show hidden activity inserts a row in the middle', () => {
  const source = turn.tools[0]!;
  turn.tools = ['read', 'edit', 'read'].map((name, index) => ({
    ...source, seq: index + 3, name, callId: 'call-' + index, resultId: 'result-' + index,
    output: ['first', 'hidden output', 'third'][index]!,
  }));
  turn.blocks = [];
  render({ ...COMPACT, timelineEdits: 'hidden' }, false, { restore: () => null, change: vi.fn() });
  click('.tool-summary-toggle');
  const previews = container.querySelectorAll<HTMLButtonElement>('[aria-label="Show read output preview"]');
  expect(previews).toHaveLength(2);
  act(() => previews[1]!.click());
  expect(get('.tool-preview-pre').textContent).toBe('third');
  click('.turn-activity-toggle');
  expect(get('[aria-label="Show edit output preview"]')).not.toBeNull();
  expect(get('.tool-preview-pre').textContent).toBe('third');
  expect(container.textContent).not.toContain('hidden output');
});

it('reveals a new tool failure even after closing a previously expanded group', () => {
  render(DETAIL_PRESETS[0].values);
  click('.tool-summary-toggle');
  expect(get('.tool-steps')).toBeNull();
  turn = { ...turn, tools: [{ ...turn.tools[0]!, status: 'error', isError: true, output: 'failed' }] };
  render(DETAIL_PRESETS[0].values);
  expect(get('.tool-summary-toggle').getAttribute('aria-expanded')).toBe('true');
  expect(get('.tool-preview-pre').textContent).toBe('failed');
});
