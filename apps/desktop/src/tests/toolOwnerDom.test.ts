// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent } from '../contract';
import {
  assistantMessage, MESSAGE_ID, MESSAGE_ID_2, session, SESSION_ID, SESSION_ID_2, snapshot, toolCallPart, toolMessage, toolResultPart, userMessage,
} from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
const events = vi.hoisted(() => ({ notify: null as null | ((event: { payload: AgentEvent }) => void) }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, callback: typeof events.notify) => {
    if (name === 'agent-event') events.notify = callback;
    return () => { if (events.notify === callback) events.notify = null; };
  },
}));

let host: HTMLDivElement;
let root: Root;
const scroll = Element.prototype.scrollIntoView;
const scrollTo = Element.prototype.scrollTo;
const repeated = 'reused-call';
function pair(message_id: string, result_id: string, value: string) {
  const diff = `--- a/${value}.ts\n+++ b/${value}.ts\n@@ -1 +1 @@\n-before\n+saved-${value}\n`;
  return [
    assistantMessage(message_id, [toolCallPart(repeated, 'write', { path: 'suggested.ts' })]),
    { ...toolMessage(result_id, [toolResultPart(repeated, 'write', `wrote ${value}`)]),
      tool_changes: [{ message_id, result_id, call_id: repeated, name: 'write', diff }] },
  ];
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  Element.prototype.scrollTo = vi.fn();
  localStorage.clear();
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  expect(JSON.stringify(localStorage)).not.toMatch(/saved-(first|second)/);
  localStorage.clear();
  Element.prototype.scrollIntoView = scroll;
  Element.prototype.scrollTo = scrollTo;
  vi.unstubAllGlobals();
  expect(invoke.mock.calls.filter(([name]) => ['read_workspace_file', 'send_prompt', 'load_session',
    'fork_session', 'get_session_review', 'open_session_anywhere'].includes(name))).toEqual([]);
});

function buttons(selector: string) {
  return [...host.querySelectorAll<HTMLButtonElement>(selector)];
}
async function activate(selector: string, index = 0) {
  const button = buttons(selector)[index];
  expect(button).toBeDefined();
  await act(async () => { button.click(); });
  await act(async () => { await vi.dynamicImportSettled(); });
}
const diffText = () => host.querySelector('.inspector-tool .inspector-panel')?.textContent;
const pressed = () => buttons('.tool-step-main').map((button) => button.getAttribute('aria-pressed'));

async function mount(boot: ReturnType<typeof snapshot>) {
  invoke.mockReset().mockImplementation(async (name) => {
    switch (name) {
      case 'bootstrap': return boot;
      case 'get_home_overview': return { workspace_path: boot.workspace_path, projects: [], sessions: boot.sessions };
      case 'get_session_archives': return {};
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'search_workspace_files': case 'list_empty_sessions': case 'prune_empty_sessions':
      case 'pending_questions': case 'pending_secret_requests': return [];
      case 'cancel_workspace_file_search': return null;
      default: throw new Error('Unexpected native command ' + name);
    }
  });
  await act(async () => { root.render(createElement(App)); });
  await act(async () => { await vi.dynamicImportSettled(); });
}

it.each([false, true])('keeps read offsets and limits in their selected primary transcript only (worker %s)', async worker => {
  const active = session({ parent_id: worker ? SESSION_ID_2 : null });
  const parent = session({ id: SESSION_ID_2 });
  const path = 'src/log file.rs';
  const label = worker ? path : path + ' · offset -3 · limit 5';
  await mount(snapshot({
    session: active, sessions: worker ? [active, parent] : [active],
    messages: [
      userMessage('e1000000-1111-4111-8111-111111111111', 'Show the end'),
      assistantMessage(MESSAGE_ID, [toolCallPart('tail', 'read', { path, offset: -3, limit: 5 })]),
      toolMessage(MESSAGE_ID_2, [toolResultPart('tail', 'read', '12: private output')]),
    ],
  }));
  expect(host.textContent).not.toContain('offset');
  await activate('.tool-summary-toggle');
  expect(host.querySelector('.tool-step-main .tool-summary')?.textContent).toBe(label);
  expect(host.querySelector('.tool-step-main .tool-summary')?.getAttribute('title')).toBe(label);
  expect(host.textContent).not.toContain('private output');
  if (!worker) {
    expect(buttons('.tool-open-file')[0].getAttribute('aria-label')).toBe('Open ' + path + ' at line 12');
    await activate('.tool-step-main');
    expect(host.querySelector('.inspector-target')?.textContent).toBe(label);
  }
});

it.each([false, true])('routes diff and inspector tabs across repeated IDs in separate prompts (%s)', async (separate) => {
  const boot = snapshot({ messages: [
    userMessage('e1000000-1111-4111-8111-111111111111', 'Please update the code'),
    ...pair(MESSAGE_ID, 'c1000000-1111-4111-8111-111111111111', 'first'),
    ...(separate ? [userMessage('e2000000-1111-4111-8111-111111111111', 'One more')] : []),
    ...pair(MESSAGE_ID_2, 'd1000000-1111-4111-8111-111111111111', 'second'),
  ] });
  await mount(boot);
  expect(buttons('.tool-view-diff')).toHaveLength(separate ? 2 : 1);
  if (!separate) expect(buttons('.tool-view-file')).toHaveLength(0);
  await activate('.tool-view-diff', separate ? 1 : 0);
  expect(diffText()).toContain('saved-second');
  expect(diffText()).not.toContain('saved-first');
  for (const [index] of buttons('.tool-summary-toggle').entries()) await activate('.tool-summary-toggle', index);
  expect(pressed()).toEqual(['false', 'true']);
  if (!separate) expect(buttons('.tool-open-file')).toHaveLength(0);
  await activate('.tool-step-main');
  expect(pressed()).toEqual(['true', 'false']);
  expect(diffText()).toContain('saved-first');
  await activate('.inspector-tabs button', 1);
  expect(diffText()).toContain('wrote first');
  await activate('.tool-step-main', 1);
  expect(pressed()).toEqual(['false', 'true']);
  expect(diffText()).toContain('saved-second');
});

it('explains an ambiguous call group without exposing either file, diff, image, output or argument actions', async () => {
  const [calls, results] = pair(MESSAGE_ID, MESSAGE_ID_2, 'first');
  await mount(snapshot({ messages: [
    userMessage('e1000000-1111-4111-8111-111111111111', 'Please inspect'),
    { ...calls, parts: [...calls.parts, toolCallPart(repeated, 'write', { path: 'secret.ts' })] },
    { ...results, parts: [
      { type: 'tool_result', call_id: repeated, name: 'write', output: 'sensitive reply',
        images: [{ media_type: 'image/png', data: 'AAAA' }], is_error: false, truncated: false },
      toolResultPart(repeated, 'write', 'failed reply', true),
    ] },
  ] }));
  expect(buttons('.tool-view-file,.tool-view-diff')).toHaveLength(0);
  expect(buttons('.tool-summary-toggle')[0].getAttribute('aria-expanded')).toBe('true');
  await activate('.tool-summary-toggle');
  expect(buttons('.tool-step-main')).toHaveLength(0);
  await activate('.tool-summary-toggle');
  expect(buttons('.tool-step-main')).toHaveLength(1);
  expect(host.querySelector('.tool-step-main')?.textContent).toContain('Outcome unknown');
  expect(buttons('.tool-open-change,.tool-open-file')).toHaveLength(0);
  expect(host.querySelector('.tool-image-badge')).toBeNull();
  await activate('.tool-expand[aria-label="Show details about unmatched results for write"]');
  const reason = 'Multiple calls share an ID. Their results could not be matched to individual calls.';
  expect(host.querySelector('.tool-preview')?.textContent).toBe(reason);
  await activate('.tool-step-main');
  expect(diffText()).toBe(reason);
  expect(host.querySelector('.inspector-tool button,.inspector-tool img,.tool-preview-open')).toBeNull();
  expect(host.textContent).not.toMatch(/sensitive reply|failed reply|saved-first|secret\.ts|suggested\.ts/);
});

it('keeps an open Inspector on its live owner when a stale tool start or completion arrives', async () => {
  await mount(snapshot({ busy: true, running_session_ids: [SESSION_ID], messages: [
    userMessage('e1000000-1111-4111-8111-111111111111', 'Please check'),
  ] }));
  const send = (payload: AgentEvent) => act(async () => { events.notify?.({ payload }); });
  const identity = { session_id: SESSION_ID, message_id: MESSAGE_ID, call_id: repeated, name: 'read' };
  const receipt = {
    ...identity, type: 'tool_call_completed' as const, output: 'exact result', is_error: false, truncated: false,
  };
  await send({ ...identity, type: 'tool_call_started', arguments: { path: 'one.rs' } });
  await activate('.tool-summary-toggle');
  await activate('.tool-step-main');
  await send({ ...receipt, name: 'write', output: 'wrong result' });
  expect(host.querySelector('.inspector-tool-name')?.textContent).toBe('read');
  expect(diffText()).toContain('waiting for output');
  await send(receipt);
  expect(diffText()).toBe('exact result');
  await send({ ...identity, type: 'tool_call_started', arguments: { path: 'other.rs' } });
  await send({ ...receipt, output: 'late reply', is_error: true });
  expect(diffText()).toBe('exact result');
  expect(host.querySelector('.inspector-target')?.textContent).toBe('one.rs');
  expect(host.textContent).not.toMatch(/other\.rs|wrong result|late reply/);
  expect(pressed()).toEqual(['true']);
});
