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

it('changes request tense only from a complete native patch and never labels ambiguous or hidden rows', () => {
  const open = vi.fn();
  const onSelectTool = vi.fn();
  const request = tool('apply_patch', start, {
    arguments: { patchText: '*** Begin Patch\n*** Update File: a.rs\n@@\n-old\n+++ literal source\n*** End Patch' },
  });
  const selected = () => container.querySelector<HTMLElement>('.tool-step-main .tool-summary')!;
  function show(step: ToolStepView, allowed = true, duplicate = false) {
    act(() => root.render(createElement(ToolTimeline, {
      tools: [step], allTools: duplicate ? [step, { ...step, messageId: 'other' }] : [step],
      selectedCallId: null, placement: 'expanded', onSelectTool,
      navigation: { open, workspace: '/project', sessionId: 'session', showReadRequests: allowed },
    })));
  }
  show(request);
  expect(selected().textContent).toBe('Requested update · a.rs');
  expect(selected().title).not.toContain('literal source');
  expect(container.querySelector('.tool-open-file')).toBeNull();
  const complete = { ...request, status: 'completed' as const,
    diff: '--- a/src/old.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-removed\n' +
      '--- /dev/null\n+++ b/src/new.rs\n@@ -0,0 +1 @@\n+++ literal source\n' };
  show(complete);
  expect(selected().title).toBe('src/old.rs +1 more · 1 added, 1 deleted');
  expect(selected().textContent).toBe(selected().title);
  act(() => selected().click());
  expect(onSelectTool).toHaveBeenCalledExactlyOnceWith(complete.callId, complete);
  show(complete, false);
  expect(selected().textContent).toBe('patch');
  show(complete, true, true);
  expect(selected().textContent).toBe('patch');
  show({ ...request, status: 'completed', changeChecked: true, diff: null });
  expect(selected().title).toBe('patch');
  expect(open).not.toHaveBeenCalled();
});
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

it('keeps serialized question choices out of the activity row and tooltip', () => {
  const prompts = [{ question: 'PRIVATE question', options: [{ label: 'PRIVATE choice' }] }];
  const step = tool('question', start, { arguments: { questions: JSON.stringify(prompts) } });
  render([step]);
  toggle();
  const row = container.querySelector('.tool-step .tool-summary');
  expect(row?.textContent).toBe('1 question');
  expect(row?.getAttribute('title')).toBe('1 question');
  expect(container.innerHTML).not.toContain('PRIVATE');
  render([{ ...step, arguments: { questions: '[PRIVATE' } }]);
  expect(container.querySelector('.tool-step .tool-summary')).toBeNull();
  expect(container.innerHTML).not.toContain('PRIVATE');
});
