// @vitest-environment jsdom
import { act, createElement as h, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { PanelActivity, TurnActivity, useReadingKeys } from '../components/TurnActivity';
import { parsePreferences, type ScreenReaderPref } from '../lib/preferences';
import { screenReaderActive } from '../contract';

vi.mock('../contract', () => ({ screenReaderActive: vi.fn() }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
let root: Root;
let host: HTMLElement;
let focused: boolean;
const hint = vi.mocked(screenReaderActive);

beforeEach(() => {
  vi.useFakeTimers();
  focused = true;
  vi.spyOn(document, 'hasFocus').mockImplementation(() => focused);
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.useRealTimers();
  vi.restoreAllMocks();
  hint.mockReset();
});

type State = ComponentProps<typeof TurnActivity>;
function render(patch: Partial<State> = {}) {
  const props: State = {
    owner: 'private workspace + id', running: true, stopping: false, retry: false,
    status: 'Thinking…', ...patch,
  };
  act(() => root.render(h(TurnActivity, props)));
}
const advance = (ms: number) => act(() => { vi.advanceTimersByTime(ms); });

it('speaks only the latest stage at a bounded rate and never reads arbitrary tool or retry labels', () => {
  render();
  const node = host.querySelector('[role="status"]')!;
  expect(node.getAttribute('aria-live')).toBe('polite');
  expect(node.getAttribute('aria-atomic')).toBe('true');
  expect(node.textContent).toBe('');
  advance(250);
  expect(node.textContent).toBe('Thinking');
  for (let n = 0; n < 30; n++) {
    render({ status: 'Running PRIVATE_TOKEN_' + n + '…' });
    advance(20);
  }
  expect(node.textContent).toBe('Thinking');
  advance(1300);
  expect(node.textContent).toBe('Using a tool');
  render({ status: 'Running read…' });
  advance(400);
  render({ retry: true, status: 'PRIVATE_KEY' });
  advance(1500);
  expect(node.textContent).toBe('Retrying');
  expect(host.innerHTML).not.toMatch(/PRIVATE|private/);
  render({ stopping: true });
  expect(node.textContent).toBe('Stopping');
  render({ running: false, result: 'cancelled' });
  expect(node.textContent).toBe('Stopped');
  advance(4000);
  expect(node.textContent).toBe('Stopped');
  expect(host.querySelector('[role="status"]')).toBe(node);
});

it('drops pending or passive cues on chat switches, settings changes, focus loss and unmount', () => {
  render({ running: false, result: 'completed' });
  expect(host.textContent).toBe('');
  render();
  advance(110);
  render({ owner: 'other', running: false, result: 'error' });
  advance(300);
  expect(host.textContent).toBe('');
  render({ owner: 'other', status: 'Running bash…' });
  advance(300);
  expect(host.textContent).toBe('Running a command');
  render({ owner: null });
  expect(host.textContent).toBe('');
  render();
  focused = false;
  act(() => { window.dispatchEvent(new Event('blur')); });
  advance(3000);
  expect(host.textContent).toBe('');
  render({ running: false, result: 'completed' });
  focused = true;
  act(() => { window.dispatchEvent(new Event('focus')); });
  expect(host.textContent).toBe('');
  render();
  advance(250);
  render({ running: false, result: 'error' });
  expect(host.textContent).toBe('Turn failed');
  render({ status: 'Responding…' });
  act(() => root.render(null));
  expect(vi.getTimerCount()).toBe(0);
});

function panel(patch: Partial<State> = {}) {
  const props: State = {
    owner: 'private workspace + turn', running: true, stopping: false, retry: false,
    status: 'Thinking…', ...patch,
  };
  act(() => root.render(h('div', null, h(TurnActivity, props), h(PanelActivity, props))));
  return host.querySelector('.dock-activity')?.textContent;
}

it('renders a private visual phase without adding another live announcement', () => {
  expect(panel()).toBe('Thinking');
  const speech = host.querySelector('[aria-live="polite"]');
  expect(panel({ status: 'Responding…' })).toBe('Responding');
  expect(panel({ status: 'Running read…' })).toBe('Reading a file');
  expect(panel({ status: 'Running bash…' })).toBe('Running a command');
  expect(panel({ status: 'Running PRIVATE_TOOL…' })).toBe('Using a tool');
  expect(panel({ status: 'PRIVATE_REASONING' })).toBe('Working');
  expect(panel({ status: 'PRIVATE_RETRY', retry: true })).toBe('Retrying');
  expect(panel({ stopping: true })).toBe('Stopping');
  expect(host.querySelector('.dock-activity')?.getAttribute('aria-live')).toBe('off');
  expect(host.querySelectorAll('[role="status"]')).toHaveLength(1);
  expect(host.querySelector('[aria-live="polite"]')).toBe(speech);
  expect(host.innerHTML).not.toMatch(/private/i);
});

it.each([
  ['completed', 'Response complete', 4500], ['error', 'Turn failed', 7000],
  ['cancelled', 'Stopped', 4500], ['max_steps', 'Step limit reached', 4500],
] as const)('shows a bounded %s result only for a turn observed while running', (result, text, duration) => {
  expect(panel({ running: false, result })).toBeUndefined();
  panel();
  expect(panel({ running: false, result })).toBe(text);
  advance(duration - 1);
  expect(panel({ running: false, result, status: 'PRIVATE_REFRESH' })).toBe(text);
  advance(1);
  expect(host.querySelector('.dock-activity')).toBeNull();
  expect(panel({ running: false, result })).toBeUndefined();
  expect(host.innerHTML).not.toMatch(/private/i);
});

it('retires visible progress across rapid chat switches, overlays, new turns, blur and background completion', () => {
  const done = { running: false, result: 'completed' } as const;
  panel();
  expect(panel({ ...done, owner: 'second' })).toBeUndefined();
  expect(panel(done)).toBeUndefined();
  panel();
  expect(panel({ owner: null })).toBeUndefined();
  expect(panel(done)).toBeUndefined();
  panel();
  expect(panel(done)).toBe('Response complete');
  act(() => {
    window.dispatchEvent(new Event('blur'));
    window.dispatchEvent(new Event('focus'));
  });
  expect(host.querySelector('.dock-activity')).toBeNull();
  panel();
  focused = false;
  act(() => window.dispatchEvent(new Event('blur')));
  expect(panel(done)).toBeUndefined();
  focused = true;
  act(() => window.dispatchEvent(new Event('focus')));
  expect(panel(done)).toBeUndefined();
  panel();
  expect(panel(done)).toBe('Response complete');
  expect(panel({ status: 'Responding…' })).toBe('Responding');
  advance(5000);
  expect(host.querySelector('.dock-activity')?.textContent).toBe('Responding');
  panel({ owner: null });
  expect(vi.getTimerCount()).toBe(0);
});

function Keys({ mode }: { mode: ScreenReaderPref }) {
  return h('span', null, useReadingKeys(mode) ? 'reading' : 'typing');
}

it('uses strict preference values and protects keyboard navigation independently from live speech', async () => {
  expect(parsePreferences({ screenReader: 'unexpected' }).screenReader).toBe('auto');
  expect(parsePreferences({ screenReader: 'on' }).screenReader).toBe('on');
  expect(parsePreferences({ screenReader: 'off' }).screenReader).toBe('off');
  let finish!: (value: boolean) => void;
  hint.mockReturnValueOnce(new Promise<boolean>((resolve) => { finish = resolve; }));
  hint.mockResolvedValueOnce(true);
  act(() => root.render(h(Keys, { mode: 'auto' })));
  await act(async () => { window.dispatchEvent(new Event('focus')); });
  expect(host.textContent).toBe('reading');
  await act(async () => { finish(false); });
  expect(host.textContent).toBe('reading');
  hint.mockRejectedValueOnce(new Error('missing signal'));
  await act(async () => { window.dispatchEvent(new Event('focus')); });
  expect(host.textContent).toBe('reading');
  act(() => root.render(h(Keys, { mode: 'off' })));
  expect(host.textContent).toBe('typing');
  act(() => root.render(h(Keys, { mode: 'on' })));
  expect(host.textContent).toBe('reading');
  window.dispatchEvent(new Event('focus'));
  expect(hint).toHaveBeenCalledTimes(3);
});
