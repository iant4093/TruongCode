// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, WorkspaceSnapshot, WorkspaceStats, WorkspacePeriod } from '../contract';
import { assistantMessage, model, session, snapshot, stepMetaPart, textPart, userMessage,
  SESSION_ID, SESSION_ID_2 } from './fixtures';

const bridge = vi.hoisted(() => ({
  invoke: vi.fn(),
  event: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: bridge.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof bridge.event) => {
    if (name === 'agent-event') bridge.event = receive;
    return () => {};
  },
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let container: HTMLDivElement;
const originalScroll = Element.prototype.scrollIntoView;
beforeEach(() => {
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  window.localStorage.clear();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  bridge.event = null;
});
afterEach(() => {
  act(() => root.unmount());
  Element.prototype.scrollIntoView = originalScroll;
  container.remove();
  expect(JSON.stringify(localStorage)).not.toContain(id);
  expect(bridge.invoke.mock.calls.some(([command]) =>
    ['compact_now', 'cancel_turn', 'send_prompt', 'load_session', 'new_session'].includes(command))).toBe(false);
  window.localStorage.clear();
  vi.unstubAllGlobals();
});

const id = 'b2e7eed5-533c-4ea1-85bf-faa9a4bc071b';
const newer = '91af8ce9-0f40-404e-bf23-a7727fb3987c';
const usage = { steps: 1, titles: 2, compactions: 1, input_tokens: 40, output_tokens: 10, cache_read_tokens: 5,
  cache_write_tokens: 2, cost_usd: 0.12345 };
interface ReadArgs { id: string; revision: number; period: WorkspacePeriod }
function report(args: ReadArgs): WorkspaceStats {
  return {
    ...args, usage, first_day: args.period === 'today' ? 20453 : 20447, last_day: 20453, history_limited: false,
    unknown_cache: false, sessions: 1, subagents: 2, user_messages: 13, assistant_messages: 3, tool_calls: 4,
    active_days: 1, longest_streak: 1, activity: [[20453, 3]], tokens: 57,
    models: [{ name: 'Other models', tokens: 57, usage }], tools: [{ name: 'read', calls: 4 }],
  };
}
const open = vi.fn();
const read = vi.fn();
beforeEach(() => {
  open.mockReset().mockResolvedValue(id);
  read.mockReset().mockImplementation(report);
});
const route = model({ cache_in_input: false, context_window: 1000 });
async function mount(changes: Partial<WorkspaceSnapshot> = {}) {
  const initial = snapshot({
    models: [route],
    messages: [userMessage('q', 'prompt'), assistantMessage('a', [textPart('reply'), stepMetaPart()])],
    context_policy: { model_id: route.id, trigger_tokens: 640, working_window: 800 },
    ...changes,
  });
  bridge.invoke.mockReset().mockImplementation(async (command: string, args: unknown) => {
    switch (command) {
      case 'bootstrap': return initial;
      case 'get_home_overview': return { workspace_path: initial.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      case 'open_workspace_stats': return open(args);
      case 'read_workspace_stats': return read(args);
      case 'close_workspace_stats': return;
      default: throw new Error('Unexpected command ' + command);
    }
  });
  await act(async () => root.render(createElement(App)));
}

const get = (selector: string) => container.querySelector<HTMLElement>(selector)!;
const meter = () => get('.context-meter');
const stats = () => get('.workspace-stats');
const chart = () => get('[role="slider"]');
const refresh = () => get('[aria-label="Refresh workspace usage"]');
const command = () => get('.palette-command-row[aria-label="Workspace usage"]');
const click = (node: HTMLElement) => act(async () => node.click());
const key = (key: string, extra: KeyboardEventInit = {}) => act(async () => {
  (document.activeElement ?? window).dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...extra }));
});
const palette = () => key('k', { ctrlKey: true, shiftKey: true, code: 'KeyK' });
const select = (period: WorkspacePeriod) => act(async () => {
  const field = get('.workspace-stats select') as HTMLSelectElement;
  field.value = period;
  field.dispatchEvent(new Event('change', { bubbles: true }));
});
const settled = () => act(async () => vi.dynamicImportSettled());
const closeCalls = () => bridge.invoke.mock.calls.filter(([name]) => name === 'close_workspace_stats');
async function show() {
  meter().focus();
  await click(meter());
  await click(get('.context-usage-dialog > button'));
  await settled();
}

it('separates cancelled tool calls with an aligned column even for rows without cancellations', async () => {
  read.mockImplementationOnce((args: ReadArgs) => ({
    ...report(args),
    tool_outcomes: { succeeded: 1, failed: 1, cancelled: 2, unfinished: 0 },
    tools: [
      { name: 'read', calls: 2, outcomes: { succeeded: 1, failed: 1, unfinished: 0 } },
      { name: 'Other tools', calls: 2, outcomes: { succeeded: 0, failed: 0, cancelled: 2, unfinished: 0 } },
    ],
  }));
  await mount();
  await show();
  const table = get('.workspace-tool-outcomes');
  expect([...table.querySelectorAll('tr')].map((row) => [...row.children].map((cell) => cell.textContent))).toEqual([
    ['Tool', 'Calls', 'Succeeded', 'Failed', 'Cancelled', 'Unfinished'],
    ['read', '2', '1', '1', '0', '0'],
    ['Other tools', '2', '0', '0', '2', '0'],
    ['All tools', '4', '1', '1', '2', '0'],
  ]);
  expect(table.querySelectorAll('th[scope=col]')).toHaveLength(6);
});

it('shows period and per-tool outcome counts, clears them on range changes and keeps legacy totals', async () => {
  read.mockImplementationOnce((args: ReadArgs) => ({
    ...report(args),
    tool_outcomes: { succeeded: 2, failed: 1, unfinished: 1, by_tool: { mcp_private: 2 } },
    tools: [
      { name: 'read', calls: 3, outcomes: { succeeded: 2, failed: 1, unfinished: 0 } },
      { name: 'Other tools', calls: 1, outcomes: { succeeded: 0, failed: 0, unfinished: 1 } },
    ],
  }));
  await mount();
  await show();
  const table = get('.workspace-tool-outcomes');
  expect(table.querySelector('caption')?.textContent).toBe('Tool outcomes');
  expect([...table.querySelectorAll('tr')].map((row) => [...row.children].map((cell) => cell.textContent))).toEqual([
    ['Tool', 'Calls', 'Succeeded', 'Failed', 'Unfinished'],
    ['read', '3', '2', '1', '0'],
    ['Other tools', '1', '0', '0', '1'],
    ['All tools', '4', '2', '1', '1'],
  ]);
  expect(table.querySelectorAll('th[scope=col]')).toHaveLength(5);
  expect(table.querySelectorAll('th[scope=row]')).toHaveLength(3);
  expect(stats().innerHTML).not.toContain('mcp_private');
  expect(stats().textContent).toContain('no clear result');
  await select('today');
  expect(get('.workspace-tool-outcomes')).toBeNull();
  expect(stats().textContent).toContain('read4');
  expect(stats().textContent).not.toContain('Unfinished');
  expect(closeCalls()).toHaveLength(0);
});

it('discards inconsistent outcomes and distinguishes no clear result from failure on retry', async () => {
  const unfinished = { succeeded: 0, failed: 0, unfinished: 4 };
  read.mockImplementationOnce((args: ReadArgs) => ({
    ...report(args), tool_outcomes: unfinished,
    tools: [{ name: 'read', calls: 4, outcomes: { ...unfinished, failed: 1, unfinished: 3, body: 'private' } }],
  }));
  await mount();
  await show();
  expect(get('.workspace-stats [role=alert]').textContent).toContain('Could not verify');
  expect(stats().innerHTML).not.toMatch(/private|Tool outcomes/);
  expect(closeCalls()).toEqual([['close_workspace_stats', { id }]]);
  read.mockImplementationOnce((args: ReadArgs) => ({
    ...report(args), tool_outcomes: unfinished,
    tools: [{ name: 'read', calls: 4, outcomes: unfinished }],
  }));
  await click(refresh());
  expect(get('.workspace-tool-outcomes tfoot').textContent).toBe('All tools4004');
  expect(stats().textContent).not.toContain('%');
});

it('counts goal checks separately from side questions and steps in model requests', async () => {
  read.mockImplementationOnce((args: ReadArgs) => {
    const current = report(args);
    const metered = { ...usage, asides: 3, goal_checks: 2 };
    return { ...current, usage: metered, models: [{ ...current.models[0], usage: metered }] };
  });
  await mount();
  await show();
  expect(stats().textContent).toContain('Goal checks2');
  expect(stats().textContent).toContain('Side questions3');
  expect(stats().textContent).toContain('Model steps1');
  expect(get('.workspace-stats tbody').textContent).toContain('Other models957');
  expect(stats().textContent).toContain('Total tokens57');
});

it('counts side questions in model requests without adding a step or a day', async () => {
  read.mockImplementationOnce((args: ReadArgs) => {
    const current = report(args);
    const metered = { ...usage, asides: 3 };
    return { ...current, usage: metered, models: [{ ...current.models[0], usage: metered }] };
  });
  await mount();
  await show();
  expect(stats().textContent).toContain('Side questions3');
  expect(get('.workspace-stats tbody').textContent).toContain('Other models757');
  expect(stats().textContent).toContain('Total tokens57');
});

it('loads only on request, keeps manual compaction separate and returns focus to the meter', async () => {
  await mount();
  meter().focus();
  await click(meter());
  expect(open).not.toHaveBeenCalled();
  expect(read).not.toHaveBeenCalled();
  expect(get('.context-usage-dialog footer button').textContent).toBe('Compact now');
  await key('Tab');
  expect(document.activeElement?.textContent).toBe('Workspace usage');
  await click(document.activeElement as HTMLElement);
  await settled();
  expect(open.mock.calls).toEqual([[{ target: {
    chat: { session_id: SESSION_ID, agent: 'build', model: route.id, workspace: '/work/demo' },
    mode: 'build', created_at: session().created_at,
  } }]]);
  expect(read.mock.calls).toEqual([[{ id, revision: 1, period: 'year' }]]);
  expect(meter().closest('[inert]')).not.toBeNull();
  expect(stats().textContent).toContain('Total tokens57');
  expect(stats().textContent).toContain('Estimated cost$0.12345');
  expect(stats().textContent).toContain('Title requests2');
  expect(stats().textContent).toContain('Compactions1');
  expect(get('.workspace-stats tbody').textContent).toContain('Other models457');
  expect(stats().textContent).not.toContain('/work');
  expect(document.activeElement?.getAttribute('aria-label')).toBe('Close workspace usage');
  for (let i = 0; i < 4; i++) await key('Tab');
  expect(document.activeElement).toBe(chart());
  await key('Home');
  expect(chart().getAttribute('aria-valuetext')).toContain('0 replies');
  await key('ArrowRight');
  expect(chart().getAttribute('aria-valuenow')).toBe('2');
  await key('End');
  expect(chart().getAttribute('aria-valuetext')).toContain('3 replies');
  await key('Tab');
  expect(document.activeElement?.getAttribute('aria-label')).toBe('Close workspace usage');
  await key('Tab', { shiftKey: true });
  expect(document.activeElement).toBe(chart());
  await palette();
  expect(get('.palette-search-input')).toBeNull();
  await key('Escape');
  await act(async () => new Promise<void>((done) => requestAnimationFrame(() => done())));
  expect(stats()).toBeNull();
  expect(document.activeElement).toBe(meter());
  expect(closeCalls()).toEqual([['close_workspace_stats', { id }]]);
});

it('allows the palette from an empty draft without creating a session', async () => {
  await mount({ session: null, sessions: [], messages: [] });
  await palette();
  expect(open).not.toHaveBeenCalled();
  await click(command());
  await settled();
  expect(open).toHaveBeenCalledWith({ target: {
    chat: { session_id: null, agent: 'build', model: route.id, workspace: '/work/demo' },
    mode: 'build', created_at: null,
  } });
  expect(stats().textContent).toContain('Total tokens57');
});

it('does not use a worker as a workspace authority', async () => {
  const worker = session({ parent_id: SESSION_ID_2 });
  await mount({ session: worker, sessions: [worker, session({ id: SESSION_ID_2 })] });
  await click(meter());
  expect(get('.context-usage-dialog').textContent).not.toContain('Workspace usage');
  await key('Escape');
  await palette();
  expect(command()?.getAttribute('aria-disabled') ?? 'true').toBe('true');
  if (command()) await click(command());
  expect(open).not.toHaveBeenCalled();
});

it('distinguishes incomplete and very small charges and clears the notes on a complete refresh', async () => {
  const tiny = { ...usage, cost_usd: 0.0000003 };
  read.mockImplementationOnce((args: ReadArgs) => ({
    ...report(args), usage: tiny, models: [{ name: 'Other models', tokens: 57, usage: tiny }],
    coverage: { missing_steps: 2, unconfirmed_costs: 1, missing_tokens: 3, payload: 'private' },
  }));
  await mount();
  await show();
  const notes = get('[aria-label="Incomplete usage records"]');
  expect(notes.textContent).toContain('2 replies with missing or conflicting usage records.');
  expect(notes.textContent).toContain('1 request without a confirmed price.');
  expect(notes.textContent).toContain('3 requests without token counts.');
  expect(stats().textContent).toContain('Recorded tokens57');
  expect(stats().textContent).toContain('Recorded cost<$0.00001');
  expect(get('.workspace-stats tbody').textContent).toContain('<$0.00001');
  expect(notes.textContent).not.toContain('private');
  const complete = { ...usage, steps: 3 };
  read.mockImplementationOnce((args: ReadArgs) => ({
    ...report(args), usage: complete, models: [{ name: 'Other models', tokens: 57, usage: complete }],
    coverage: { missing_steps: 0, unconfirmed_costs: 0, missing_tokens: 0 },
  }));
  await click(refresh());
  expect(stats().textContent).toContain('Estimated cost$0.12345');
  expect(stats().textContent).toContain('Total tokens57');
  expect(stats().querySelector('[aria-label="Incomplete usage records"]')).toBeNull();
  expect(stats().textContent).not.toContain('Some requests may have no recorded price');
});

it('never presents missing measurements as a free call or suppresses a reply with no step', async () => {
  const none = { steps: 1, input_tokens: 0, output_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0, cost_usd: 0 };
  read.mockImplementationOnce((args: ReadArgs) => ({
    ...report(args), usage: none, tokens: 0, models: [{ name: 'Other models', tokens: 0, usage: none }],
    coverage: { missing_steps: 2, unconfirmed_costs: 1, missing_tokens: 1 },
  }));
  await mount();
  await show();
  expect(stats().textContent).toContain('Recorded tokensUnreported');
  expect(stats().textContent).toContain('Recorded costUnreported');
  expect(get('.workspace-stats tbody').textContent).toContain('Other models1UnreportedUnreported');
  expect(stats().textContent).not.toContain('$0.00');
  read.mockImplementationOnce((args: ReadArgs) => ({
    ...report(args), usage: { ...none, steps: 0 }, tokens: 0, models: [], sessions: 0, subagents: 0,
    user_messages: 0, tools: [], tool_calls: 0, coverage: { missing_steps: 3, unconfirmed_costs: 0, missing_tokens: 0 },
  }));
  await click(refresh());
  expect(stats().textContent).toContain('3 replies with missing or conflicting usage records.');
  expect(stats().textContent).not.toContain('No recorded activity');
  expect(stats().textContent).not.toContain('$0.00');
});

it('ignores out-of-order ranges and never reuses the result while refreshing', async () => {
  await mount();
  await show();
  let finish!: (value: WorkspaceStats) => void;
  read.mockReturnValueOnce(new Promise<WorkspaceStats>((resolve) => { finish = resolve; }));
  await select('all');
  expect(stats().textContent).not.toContain('Total tokens');
  await select('today');
  expect(chart().children).toHaveLength(1);
  expect(open).toHaveBeenCalledTimes(1);
  expect(read.mock.calls.slice(1)).toEqual([[{ id, revision: 2, period: 'all' }], [{ id, revision: 3, period: 'today' }]]);
  await act(async () => finish({ ...report({ id, revision: 2, period: 'all' }), sessions: 999 }));
  expect(stats().textContent).not.toContain('999');
  expect(chart().children).toHaveLength(1);
  expect(closeCalls()).toHaveLength(0);
});

it('reacquires an exact display after native errors and hides invalid or foreign responses', async () => {
  open.mockResolvedValueOnce(id).mockResolvedValue(newer);
  read.mockRejectedValueOnce(new Error('private path /private/data')).mockReturnValueOnce(report({ id, revision: 2, period: 'year' }));
  await mount();
  await show();
  expect(get('.workspace-stats [role="alert"]').textContent).not.toContain('/private');
  expect(closeCalls()).toEqual([['close_workspace_stats', { id }]]);
  await click(refresh());
  expect(stats().textContent).toContain('Could not verify');
  expect(stats().textContent).not.toContain('Total tokens');
  await click(refresh());
  expect(stats().textContent).toContain('Total tokens57');
  expect(read.mock.calls.at(-1)).toEqual([{ id: newer, revision: 3, period: 'year' }]);
});

it('closes only a stale opening when a second report is already on screen', async () => {
  let finish!: (value: string) => void;
  open.mockReturnValueOnce(new Promise<string>((resolve) => { finish = resolve; })).mockResolvedValue(newer);
  await mount();
  await show();
  await key('Escape');
  await show();
  await act(async () => finish(id));
  expect(closeCalls()).toEqual([['close_workspace_stats', { id }]]);
  expect(read.mock.calls).toEqual([[{ id: newer, revision: 1, period: 'year' }]]);
  expect(stats().textContent).toContain('Total tokens57');
});

it('releases a pending scan for permissions and ignores retired handlers and late reports', async () => {
  let finish!: (value: WorkspaceStats) => void;
  read.mockReturnValueOnce(new Promise<WorkspaceStats>((resolve) => { finish = resolve; }));
  await mount({ busy: true, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID] });
  await show();
  const previous = refresh();
  await act(async () => bridge.event?.({ payload: { type: 'permission_requested',
    request: { id: 'review', session_id: SESSION_ID, action: 'edit', target: 'example' },
  } }));
  expect(stats()).toBeNull();
  expect(get('.permission-dialog')).not.toBeNull();
  await click(previous);
  await act(async () => finish(report({ id, revision: 1, period: 'year' })));
  expect(stats()).toBeNull();
  expect(read).toHaveBeenCalledTimes(1);
  expect(closeCalls()).toEqual([['close_workspace_stats', { id }]]);
});
