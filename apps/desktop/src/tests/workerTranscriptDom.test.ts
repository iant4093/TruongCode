// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, SessionDto, WorkspaceSnapshot } from '../contract';
import { draftStorageKey, saveDrafts } from '../lib/drafts';
import { enqueuePrompt, loadQueueStore, queueForSession, saveQueueStore } from '../lib/followups';

const bridge = vi.hoisted(() => ({
  invoke: vi.fn(),
  agentEvent: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: bridge.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
// Avoid starting xterm's canvas probes in jsdom.
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof bridge.agentEvent) => {
    if (name === 'agent-event') bridge.agentEvent = receive;
    return () => {};
  },
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const owner: SessionDto = {
  id: '10000000-1000-4000-8000-100000000001', parent_id: null,
  title: 'Main conversation', mode: 'build', model_id: 'test', created_at: 1, updated_at: 2,
};
const worker: SessionDto = {
  ...owner, id: '10000000-1000-4000-8000-100000000002', parent_id: owner.id, title: 'Inspect files',
};

function snapshot(session: SessionDto, busy: boolean): WorkspaceSnapshot {
  return {
    session,
    sessions: [worker, owner],
    workspace_path: '/work/demo',
    model_id: 'test', mode: 'build', busy,
    running_session_id: busy ? session.id : null,
    running_session_ids: busy ? [session.id] : [],
    models: [], reasoning_effort: null, reasoning_variants: [], warnings: [],
    messages: [{
      id: 'message', session_id: session.id, role: 'user', created_at: 2,
      parts: [{ type: 'text', text: session === worker ? 'Inspect the parser' : 'Review the results' }],
    }],
  };
}

let root: Root;
let container: HTMLDivElement;
beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal('matchMedia', () => ({
    matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn(),
  }));
  bridge.invoke.mockReset();
  bridge.agentEvent = null;
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
  localStorage.clear();
});

async function mount(busy: boolean, emptyPlan = false) {
  let displayed: WorkspaceSnapshot = snapshot(worker, busy);
  if (emptyPlan) {
    displayed = { ...displayed, session: { ...worker, mode: 'plan' }, mode: 'plan', messages: [] };
  }
  bridge.invoke.mockImplementation(async (command: string) => {
    switch (command) {
      case 'bootstrap': return displayed;
      case 'load_session':
        displayed = snapshot(owner, false);
        if (busy) {
          displayed.running_session_id = worker.id;
          displayed.running_session_ids = [worker.id];
        }
        return displayed;
      case 'get_home_overview': return { workspace_path: '/work/demo', sessions: [], projects: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native request ' + command);
    }
  });
  saveDrafts({ [draftStorageKey(owner.id)]: 'My parent draft' });
  saveQueueStore(enqueuePrompt({}, worker.id, 'Earlier queued worker prompt').store);
  await act(async () => root.render(createElement(App)));
  return () => {
    displayed = snapshot(displayed.session ?? worker, false);
    bridge.agentEvent?.({
      payload: { type: 'turn_finished', session_id: worker.id, reason: 'completed', steps: 1 },
    });
  };
}

function expectNoSubmissions() {
  for (const name of ['send_prompt', 'send_prompt_to_session', 'steer_prompt']) {
    expect(bridge.invoke.mock.calls.some(([command]) => command === name)).toBe(false);
  }
  expect(queueForSession(loadQueueStore(), worker.id).map((entry) => entry.text))
    .toEqual(['Earlier queued worker prompt']);
}

describe('Stored worker transcript in the desktop app', () => {
  it('keeps history visible and opens the parent with its own saved draft', async () => {
    await mount(false);
    expect(container.querySelector('.transcript-content')?.textContent).toContain('Inspect the parser');
    const notice = container.querySelector('.worker-transcript');
    expect(notice?.textContent).toContain('View only');
    expect(container.querySelector('.composer-dock textarea')).toBeNull();
    expect(container.querySelector('.followup-queue')).toBeNull();
    const open = notice?.querySelector('button');
    expect(open?.textContent).toContain('Open parent chat');
    await act(async () => open?.click());
    expect(bridge.invoke).toHaveBeenCalledWith('load_session', { sessionId: owner.id });
    expect(container.querySelector('.worker-transcript')).toBeNull();
    expect(container.querySelector('.transcript-content')?.textContent).toContain('Review the results');
    expect(container.querySelector<HTMLTextAreaElement>('.composer-dock textarea')?.value)
      .toBe('My parent draft');
    expectNoSubmissions();
  });

  it('retains Stop for a running worker and never drains a stale queue on completion', async () => {
    const finish = await mount(true);
    const notice = container.querySelector('.worker-transcript');
    expect(notice?.textContent).toContain('Stop');
    expect(container.querySelector('.composer-dock textarea')).toBeNull();
    expect(container.querySelector('.composer-queue, .composer-steer')).toBeNull();
    expect(bridge.agentEvent).not.toBeNull();
    await act(async () => finish());
    expect(container.querySelector('.worker-transcript')?.textContent).not.toContain('Stop');
    expectNoSubmissions();
  });

  it('never auto-sends an older worker queue after returning to the parent', async () => {
    const finish = await mount(true);
    const open = container.querySelector<HTMLButtonElement>('.worker-transcript button:last-child');
    await act(async () => open?.click());
    expect(container.querySelector('.composer-dock textarea')).not.toBeNull();
    await act(async () => finish());
    expectNoSubmissions();
  });

  it('leaves an empty Plan worker intact without offering a new thread', async () => {
    await mount(false, true);
    expect(container.querySelector('.worker-transcript')).not.toBeNull();
    expect(container.querySelector('.new-thread-stage, .composer-dock textarea')).toBeNull();
    expect(bridge.invoke.mock.calls.some(([command]) => command === 'switch_mode')).toBe(false);
    expectNoSubmissions();
  });
});
