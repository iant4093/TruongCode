// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { useGoalStatus } from '../components/GoalDialog';
import type { AsideTarget, GoalView } from '../contract';

const native = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke: native }));

const target: AsideTarget = {
  chat: { workspace: '/demo', session_id: 's1', agent: 'build', model: 'fixture' },
  created_at: 3, provider: 'test', base_model: 'fixture', mode: 'build',
};
const nonce = 'a0123456-1234-4567-8a00-000000000001';
const paused: GoalView = {
  workspace: '/demo', session_id: 's1', created_at: 3, active_turn: null,
  goal: { revision: nonce, objective: 'Check the fixture', reason: '', complete: false, rounds: 3, stalls: 0 },
};
const running = { ...paused, active_turn: nonce };
const stale = 'The chat or its settings changed. Review the goal again.';
let root: Root;
let host: HTMLDivElement;
let renders: string[];

function Probe({ owner, revision }: { owner: string; revision: number }) {
  const view = useGoalStatus({ target: owner ? { ...target } : null, owner, revision, busy: false });
  const label = view === undefined ? 'waiting' : !view ? 'failed' : view.active_turn ? 'running' : 'paused';
  renders.push(label);
  return createElement('output', null, label);
}

const show = (owner = 'A', revision = 0) => act(async () => root.render(createElement(Probe, { owner, revision })));
const tick = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const status = () => host.textContent;
const hang = () => new Promise<GoalView>(() => {});

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  native.mockReset();
  renders = [];
  host = document.createElement('div');
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  expect(vi.getTimerCount()).toBe(0);
  vi.useRealTimers();
  vi.unstubAllGlobals();
  for (const call of native.mock.calls) expect(call).toEqual(['read_goal', { target }]);
});

it('drops the old pause button on a stale poll and stops polling once idle', async () => {
  native.mockResolvedValueOnce(running).mockRejectedValueOnce(stale).mockResolvedValueOnce(paused);
  await show();
  expect(status()).toBe('running');
  await tick(2999);
  expect(native).toHaveBeenCalledTimes(1);
  await tick(1);
  expect(status()).toBe('waiting');
  await tick(999);
  expect(native).toHaveBeenCalledTimes(2);
  await tick(1);
  expect(status()).toBe('paused');
  await tick(90_000);
  expect(native).toHaveBeenCalledTimes(3);
});

it('bounds a hung read and cannot accept its reply or cancel the new poll', async () => {
  let release!: (view: GoalView) => void;
  native.mockImplementationOnce(() => new Promise<GoalView>(resolve => { release = resolve; }))
    .mockResolvedValueOnce(running).mockResolvedValueOnce(paused);
  await show();
  await tick(15_999);
  expect(status()).toBe('waiting');
  expect(native).toHaveBeenCalledTimes(1);
  await tick(1);
  expect(status()).toBe('running');
  await act(async () => release(paused));
  expect(status()).toBe('running');
  await tick(3_000);
  expect(status()).toBe('paused');
  expect(native).toHaveBeenCalledTimes(3);
});

it('ends repeated transient failures at a manual reload with a fresh budget', async () => {
  native.mockRejectedValue(stale);
  await show();
  for (const delay of [1_000, 2_000, 4_000]) {
    expect(status()).toBe('waiting');
    await tick(delay);
  }
  expect(status()).toBe('failed');
  await tick(90_000);
  expect(native).toHaveBeenCalledTimes(4);
  native.mockRejectedValueOnce(stale).mockResolvedValueOnce(paused);
  await show('A', 1);
  expect(status()).toBe('waiting');
  await tick(1_000);
  expect(status()).toBe('paused');
  expect(native).toHaveBeenCalledTimes(6);
});

it('will not flash a previous result on a rapid return or accept late reads from another tab', async () => {
  let release!: (view: GoalView) => void;
  native.mockResolvedValueOnce(running)
    .mockImplementationOnce(() => new Promise<GoalView>(resolve => { release = resolve; }))
    .mockImplementationOnce(hang);
  await show();
  await show('B');
  renders = [];
  await show();
  await act(async () => release(running));
  expect(renders.length).toBeGreaterThan(0);
  expect(new Set(renders)).toEqual(new Set(['waiting']));
  await show('');
  await tick(90_000);
  expect(native).toHaveBeenCalledTimes(3);
});

it('cancels pending retries on a revision change and never retries a malformed reply or private error', async () => {
  native.mockRejectedValueOnce(stale).mockResolvedValueOnce({ ...paused, workspace: '/other' })
    .mockRejectedValueOnce('PRIVATE');
  await show();
  await show('A', 1);
  expect(status()).toBe('failed');
  await tick(90_000);
  expect(native).toHaveBeenCalledTimes(2);
  await show('A', 2);
  expect(status()).toBe('failed');
  await tick(90_000);
  expect(native).toHaveBeenCalledTimes(3);
});
