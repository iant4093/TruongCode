// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { TranscriptTurns, TurnCard } from '../components/TurnCard';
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

it.each(['hidden', 'grouped'] as const)('subscribes %s progress to Find without materializing unrelated content', timelineCommentary => {
  const detail = { ...DETAIL_PRESETS[4].values, timelineCommentary };
  const saved = createElement(TurnCard, {
    turn, detail, onSelectTool: vi.fn(), onForkHere: vi.fn(), onRewindHere: vi.fn(),
    sessionLinks: new Map(), onQuote: vi.fn(), onOpenSessionLink: vi.fn(),
  });
  const show = (finding: boolean) => act(() => {
    root.render(createElement(TranscriptTurns, { finding, children: saved }));
  });
  show(false);
  const final = get('[data-find-message-id="n"]');
  expect(final.textContent).toContain('Final answer');
  expect(get('[data-find-message-id="m"]')).toBeNull();
  show(true);
  expect(get('[data-find-message-id="m"]').textContent).toContain('Progress text');
  expect(get('.turn-progress-message')).toBeNull();
  expect(get('.reasoning, .tool-timeline')).toBeNull();
  expect(container.textContent).not.toContain('NEVER_SHOWN');
  expect(get('[data-find-message-id="n"]')).toBe(final);
  show(false);
  expect(get('[data-find-message-id="m"]')).toBeNull();
  expect(!!get('.turn-progress-message')).toBe(timelineCommentary === 'grouped');
  expect(get('[data-find-message-id="n"]')).toBe(final);
});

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

it('pins only an expanded group of visible tools and restores the same toggle on manual collapse', () => {
  container.className = 'workbench-scroll';
  render(COMPACT);
  click('.tool-summary-toggle');
  // todowrite is hidden. An otherwise single tool must never pin.
  expect(get('[data-tool-group]')).toBeNull();
  turn = { ...turn, tools: [turn.tools[0]!, { ...turn.tools[0]!, seq: 4, callId: 'second' }] };
  render(COMPACT);
  const group = get('[data-tool-group]');
  const row = get('.tool-summary-row');
  const button = get('.tool-summary-toggle');
  expect(group.contains(row)).toBe(true);
  expect(container.querySelectorAll('.tool-summary-toggle')).toHaveLength(1);
  row.style.position = 'sticky';
  container.scrollTop = 525;
  container.getBoundingClientRect = () => new DOMRect(0, 90, 720, 405);
  Object.defineProperty(container, 'offsetWidth', { value: 600 });
  group.getBoundingClientRect = () => new DOMRect(0, -390, 720, 825);
  row.getBoundingClientRect = () => new DOMRect(0, group.hasAttribute('data-tool-group') ? 90 : -390, 720, 32);
  button.focus();
  click('.tool-summary-toggle');
  expect(container.scrollTop).toBeCloseTo(125);
  expect(get('[data-tool-group]')).toBeNull();
  expect(get('.tool-summary-toggle')).toBe(button);
  expect(document.activeElement).toBe(button);
  expect(get('.tool-steps')).toBeNull();
  click('.tool-summary-toggle');
  expect(container.scrollTop).toBeCloseTo(125);
});
