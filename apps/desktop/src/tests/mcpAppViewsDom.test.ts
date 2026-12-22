// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ToolTimeline } from '../components/ToolTimeline';
import type { McpAppLink } from '../contract';
import { createTurn, type ToolStepView, type TurnView } from '../lib/ledger';
import { matchingView, useMcpAppViews } from '../lib/mcpAppViews';

const ipc = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', async (load) => ({
  ...await load<typeof import('@tauri-apps/api/core')>(),
  invoke: ipc,
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const tool: ToolStepView = {
  callId: 'call', messageId: 'step', name: 'wx_report', arguments: {}, argumentsText: '{}',
  status: 'completed', progress: '', output: 'Cloudy', isError: false, truncated: false,
  images: [], diff: null, durationMs: 10, startedAt: 50, finishedAt: 60, seq: 1,
};
const link: McpAppLink = {
  session_id: 'chat', message_id: 'step', call_id: 'call', tool: 'wx_report',
  id: 'opaque', server: 'wx', remaining_ms: 1000,
};
const turn: TurnView = { ...createTurn('first', null, null), status: 'completed', tools: [tool] };
let root: Root;
let container: HTMLDivElement;

function Probe({ session, entry, workspace }: { session: string; entry?: TurnView; workspace: string }) {
  const appViews = useMcpAppViews(workspace, session, entry);
  return createElement(ToolTimeline, {
    tools: entry?.tools ?? [], selectedCallId: null, appViews, onSelectTool: vi.fn(),
    navigation: { sessionId: session, workspace, open: vi.fn() },
  });
}

const render = async (session: string, entry?: TurnView, workspace = '/project') => {
  await act(async () => { root.render(createElement(Probe, { session, entry, workspace })); });
};
const button = () => container.querySelector<HTMLButtonElement>('.tool-app-preview button');
beforeEach(() => {
  vi.useFakeTimers();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  ipc.mockReset();
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.useRealTimers();
});

it('offers the original completed result and reads only on an explicit click', async () => {
  let done!: () => void;
  ipc.mockResolvedValueOnce([link]).mockImplementationOnce(() => new Promise<void>((resolve) => { done = resolve; }));
  await render('chat', turn);
  expect(ipc.mock.calls).toEqual([['list_mcp_app_views', { sessionId: 'chat' }]]);
  expect(button()?.getAttribute('aria-label')).toBe('Open read-only app from wx');
  expect(container.textContent).toContain('Read-only');
  act(() => {
    button()!.focus();
    button()!.click();
    button()!.click();
  });
  expect(document.activeElement).toBe(button());
  expect(button()?.getAttribute('aria-busy')).toBe('true');
  expect(ipc.mock.calls.slice(1)).toEqual([['open_mcp_app_view', { sessionId: 'chat', viewId: 'opaque' }]]);
  await act(async () => { done(); });
  expect(document.activeElement).toBe(button());
  await render('chat', turn);
  expect(ipc).toHaveBeenCalledTimes(2);
  act(() => { vi.advanceTimersByTime(1100); });
  expect(button()).toBeNull();
  expect(ipc).toHaveBeenCalledTimes(2);
});

it('does not attach a stale or ambiguous link to a different step', () => {
  for (const changes of [
    { call_id: 'other' }, { message_id: 'other' }, { tool: 'wx_error' },
    { id: '' }, { server: '' }, { session_id: 'other' }, { remaining_ms: 0 },
  ]) expect(matchingView([{ ...link, ...changes }], 'chat', tool, [tool])).toBeUndefined();
  expect(matchingView([link, { ...link, id: 'duplicate' }], 'chat', tool, [tool])).toBeUndefined();
  expect(matchingView([link], 'chat', tool, [tool, { ...tool }])).toBeUndefined();
  expect(matchingView([link], 'chat', tool, [tool, { ...tool, messageId: 'later' }])).toBe(link);
});

it('skips workers, unfinished, failed and incomplete calls without issuing IPC', async () => {
  await render('chat');
  await render('', turn);
  await render('chat', { ...turn, status: 'streaming' });
  await render('chat', { ...turn, status: 'cancelled' });
  await render('chat', { ...turn, tools: [] });
  for (const overrides of [{ truncated: true }, { isError: true }, { messageId: null }, { callId: '' }]) {
    await render('chat', { ...turn, tools: [{ ...tool, ...overrides }] });
  }
  expect(button()).toBeNull();
  expect(ipc).not.toHaveBeenCalled();
});

it('drops delayed links after a session or workspace round trip', async () => {
  let late!: (value: McpAppLink[]) => void;
  ipc.mockImplementationOnce(() => new Promise((resolve) => { late = resolve; })).mockResolvedValue([]);
  await render('chat', turn);
  await render('other', turn);
  await render('chat', turn, '/new');
  await render('chat', turn);
  await act(async () => { late([link]); });
  expect(button()).toBeNull();
  expect(ipc).toHaveBeenCalledTimes(4);
  expect(vi.getTimerCount()).toBe(0);
});

it('reports a local failure without exposing a server response or discarding tool output', async () => {
  ipc.mockResolvedValueOnce([link]).mockRejectedValueOnce(new Error('private ui://token'));
  await render('chat', turn);
  await act(async () => { button()!.click(); });
  expect(container.textContent).toContain('Could not open the view');
  expect(container.innerHTML).not.toContain('private');
  expect(container.innerHTML).not.toContain('ui://');
  expect(button()?.getAttribute('aria-busy')).toBe('false');
  act(() => container.querySelector<HTMLButtonElement>('.tool-expand')!.click());
  expect(container.textContent).toContain('Cloudy');
  await render('chat');
  expect(button()).toBeNull();
  expect(vi.getTimerCount()).toBe(0);
});
