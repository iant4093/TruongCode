// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ToolTimeline } from '../components/ToolTimeline';
import type { ToolStepView } from '../lib/ledger';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const start = Date.UTC(2026, 0, 1);
let root: Root;
let container: HTMLDivElement;
let hidden = false;

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(start);
  hidden = false;
  vi.spyOn(document, 'hidden', 'get').mockImplementation(() => hidden);
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.useRealTimers();
});

function tool(name: string, startedAt: number | null, overrides: Partial<ToolStepView> = {}): ToolStepView {
  return {
    callId: name, messageId: 'assistant', name, arguments: {}, argumentsText: '{}', status: 'running',
    progress: '', output: '', isError: false, truncated: false, images: [], diff: null,
    durationMs: null, startedAt, finishedAt: null, seq: 1, ...overrides,
  };
}

function render(tools: ToolStepView[]) {
  act(() => root.render(createElement(ToolTimeline, { tools, selectedCallId: null, onSelectTool: vi.fn() })));
}
const toggle = () => act(() => container.querySelector<HTMLButtonElement>('.tool-summary-toggle')!.click());
const durations = () => [...container.querySelectorAll('.tool-duration')].map((el) => el.textContent);
const advance = (ms: number) => act(() => { vi.advanceTimersByTime(ms); });
function visibility(hide: boolean) {
  hidden = hide;
  act(() => { document.dispatchEvent(new Event('visibilitychange')); });
}

it('tracks the named live call when collapsed and ticks only leaf labels on one clock when expanded', () => {
  const args = vi.fn(() => ({ command: 'echo hello' }));
  const shell = tool('bash', start - 57_000);
  Object.defineProperty(shell, 'arguments', { get: args });
  render([
    shell, tool('read', start - 1000),
    tool('subagent', start, { arguments: { action: 'wait', thread: 'audit' } }),
    tool('todowrite', start - 90_000),
  ]);
  expect(container.querySelector('.tool-summary-label')?.textContent).toContain('audit');
  expect(durations()).toEqual(['Running for 0s']);
  advance(2000);
  expect(durations()).toEqual(['Running for 2s']);
  toggle();
  expect(durations()).toEqual(['Running for 59s', 'Running for 3s', 'Running for 2s']);
  expect(vi.getTimerCount()).toBe(1);
  args.mockClear();
  advance(2000);
  expect(args).not.toHaveBeenCalled();
  expect(durations()).toEqual(['Running for 1m 1s', 'Running for 5s', 'Running for 4s']);
  toggle();
  expect(durations()).toEqual(['Running for 4s']);
  expect(vi.getTimerCount()).toBe(1);
});

it('stops on hide, catches up once on restore and disarms across completion and remount', () => {
  render([tool('bash', start)]);
  advance(2400);
  expect(durations()).toEqual(['Running for 2s']);
  visibility(true);
  expect(vi.getTimerCount()).toBe(0);
  advance(60_000);
  expect(durations()).toEqual(['Running for 2s']);
  visibility(false);
  visibility(false);
  expect(durations()).toEqual(['Running for 1m 2s']);
  expect(vi.getTimerCount()).toBe(1);
  render([tool('bash', start, { status: 'completed', durationMs: 1550, finishedAt: start + 1550 })]);
  toggle();
  expect(vi.getTimerCount()).toBe(0);
  expect(durations()).toEqual(['1.6s']);
  advance(6000);
  expect(durations()).toEqual(['1.6s']);
  visibility(true);
  render([tool('read', start)]);
  expect(vi.getTimerCount()).toBe(0);
  act(() => root.render(null));
  visibility(false);
  expect(vi.getTimerCount()).toBe(0);
  render([tool('read', start)]);
  expect(durations()).toEqual(['Running for 1m 8s']);
  act(() => root.render(null));
  expect(vi.getTimerCount()).toBe(0);
});

it('never borrows a start from a sibling or invents one for replayed or failed calls', () => {
  const unknown = tool('subagent', null);
  render([tool('read', start), unknown]);
  expect(durations()).toEqual([]);
  expect(vi.getTimerCount()).toBe(0);
  toggle();
  expect(durations()).toEqual(['Running for 0s', 'running…']);
  render([unknown, tool('write', NaN), tool('bash', -1), tool('edit', start, {
    status: 'error', isError: true, durationMs: 92, finishedAt: start + 92,
  })]);
  expect(durations()).toEqual(['running…', 'running…', 'running…', '92ms']);
  expect(container.querySelector('.tool-summary-error')?.textContent).toContain('1 failed');
  render([tool('todowrite', start)]);
  expect(container.textContent).toBe('');
  expect(vi.getTimerCount()).toBe(0);
});
