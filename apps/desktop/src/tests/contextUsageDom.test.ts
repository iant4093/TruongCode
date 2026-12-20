// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, WorkspaceSnapshot } from '../contract';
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
  window.localStorage.clear();
  vi.unstubAllGlobals();
});

const route = model({ cache_in_input: false, context_window: 1000 });
async function mount(changes: Partial<WorkspaceSnapshot> = {}) {
  const initial = snapshot({
    models: [route],
    messages: [userMessage('q', 'prompt'), assistantMessage('a', [textPart('reply'), stepMetaPart()])],
    context_policy: { model_id: route.id, trigger_tokens: 640, working_window: 800 },
    ...changes,
  });
  bridge.invoke.mockReset().mockImplementation(async (command: string) => {
    switch (command) {
      case 'bootstrap': return initial;
      case 'get_home_overview': return { workspace_path: initial.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      case 'compact_now': return false;
      default: throw new Error('Unexpected command ' + command);
    }
  });
  await act(async () => root.render(createElement(App)));
}
const button = () => container.querySelector<HTMLButtonElement>('button.context-meter')!;
const dialog = () => container.querySelector<HTMLElement>('.context-usage-dialog');
const click = (node: HTMLElement) => act(async () => node.click());

it('shows the live session figures and keeps manual summarization a separate explicit action', async () => {
  await mount();
  expect(button().getAttribute('aria-label')).toContain('13% of context used');
  expect(button().getAttribute('aria-label')).toContain('135 session tokens');
  await click(button());
  expect(dialog()?.textContent).toContain('135 of 1,000');
  expect(dialog()?.textContent).toContain('640 tokens');
  expect(dialog()?.textContent).toContain('800-token working window');
  expect(dialog()?.textContent).toContain('Cache writes5');
  expect(document.activeElement?.getAttribute('aria-label')).toBe('Close usage details');
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    await new Promise<void>((done) => requestAnimationFrame(() => done()));
  });
  expect(dialog()).toBeNull();
  expect(bridge.invoke.mock.calls.some(([name]) => name === 'compact_now')).toBe(false);
  await click(button());
  await click(dialog()!.querySelector<HTMLButtonElement>('footer button')!);
  expect(bridge.invoke.mock.calls.filter(([name]) => name === 'compact_now')).toHaveLength(1);
  expect(dialog()).toBeNull();
});

it('keeps workers read-only and manually configured compaction distinct from unknown', async () => {
  await mount({
    session: session({ parent_id: SESSION_ID_2 }), sessions: [session({ parent_id: SESSION_ID_2 })],
    context_policy: { model_id: route.id, trigger_tokens: null, working_window: null },
  });
  await click(button());
  expect(dialog()?.textContent).toContain('Automatic compaction is off');
  expect(dialog()?.textContent).not.toContain('Compact now');
});

it('resets the ring on compaction, ignoring hidden events and restoring from the next model step', async () => {
  await mount({ busy: true, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID] });
  const compact = { type: 'context_compacted' as const, session_id: SESSION_ID,
    compacted_up_to_message_id: 'q', summary: 'done' };
  await act(async () => bridge.event?.({ payload: { ...compact, session_id: SESSION_ID_2 } }));
  expect(button().getAttribute('aria-label')).toContain('13%');
  await act(async () => bridge.event?.({ payload: compact }));
  expect(button().getAttribute('aria-label')).toContain('Context compacted');
  await act(async () => bridge.event?.({ payload: {
    type: 'step_finished', step: 2, model_id: route.id, session_id: SESSION_ID, message_id: 'new',
    usage: { input_tokens: 220, output_tokens: 50, cache_read_tokens: 30, cache_write_tokens: 0 },
    cost_usd: 0.05,
  } }));
  expect(button().getAttribute('aria-label')).toContain('30%');
  await click(button());
  expect(dialog()?.textContent).not.toContain('Compact now');
});
