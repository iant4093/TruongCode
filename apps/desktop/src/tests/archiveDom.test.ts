// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { SessionDto, WorkspaceSnapshot } from '../contract';
import { emptySessionUiState, loadSessionState, saveSessionState } from '../lib/sessionState';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const active: SessionDto = {
  id: '10000000-1000-4000-8000-100000000001', parent_id: null,
  title: 'Current chat', mode: 'build', model_id: 'test', created_at: 1, updated_at: 2,
};
const other = { ...active, id: '10000000-1000-4000-8000-100000000002', title: 'Other chat' };
const snapshot: WorkspaceSnapshot = {
  session: active, sessions: [active, other], workspace_path: '/work/demo',
  model_id: 'test', mode: 'build', busy: false, running_session_id: null,
  running_session_ids: [], models: [], reasoning_effort: null, reasoning_variants: [], warnings: [],
  messages: [{
    id: 'message', session_id: active.id, role: 'user', created_at: 2,
    parts: [{ type: 'text', text: 'Current prompt' }],
  }],
};

let root: Root;
let container: HTMLDivElement;
beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal('matchMedia', () => ({
    matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn(),
  }));
  invoke.mockReset();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
});

async function mount(load?: () => Promise<Record<string, boolean>>) {
  invoke.mockImplementation(async (command: string) => {
    switch (command) {
      case 'bootstrap': return snapshot;
      case 'get_session_archives': if (load) return load(); break;
      case 'set_session_archived': if (load) return; break;
      case 'get_home_overview': return { workspace_path: '/work/demo', sessions: [], projects: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'prune_empty_sessions':
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
    }
    throw new Error('Unavailable ' + command);
  });
  await act(async () => root.render(createElement(App)));
}

async function toggle() {
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', {
      key: 's', code: 'KeyS', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
    }));
  });
}

describe('workbench archive sync', () => {
  it('applies native changes before pruning and refreshes archives after returning to the window', async () => {
    saveSessionState({ ...emptySessionUiState(), archived: ['legacy', active.id], pinned: ['pin'] });
    let archived = true;
    await mount(async () => ({ [active.id]: false, [other.id]: archived }));
    expect(loadSessionState().archived).toEqual(['legacy', other.id]);
    expect(loadSessionState().pinned).toEqual(['pin']);
    expect(invoke).toHaveBeenCalledWith('prune_empty_sessions', {
      keepIds: expect.arrayContaining([other.id, 'legacy', 'pin']),
      expectedWorkspace: snapshot.workspace_path,
    });
    archived = false;
    vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 5000);
    await act(async () => { window.dispatchEvent(new Event('focus')); });
    expect(loadSessionState().archived).toEqual(['legacy']);
  });

  it('does not hold startup or let a slow native read undo a later archive and restore', async () => {
    let resolve!: (rows: Record<string, boolean>) => void;
    const response = new Promise<Record<string, boolean>>((done) => { resolve = done; });
    await mount(() => response);
    expect(container.querySelector('.composer-dock textarea')).not.toBeNull();
    await toggle();
    expect(loadSessionState().archived).toEqual([active.id]);
    await toggle();
    expect(invoke).toHaveBeenCalledWith('set_session_archived', { sessionId: active.id, archived: true });
    expect(invoke).toHaveBeenCalledWith('set_session_archived', { sessionId: active.id, archived: false });
    await act(async () => resolve({ [active.id]: true, [other.id]: true }));
    expect(loadSessionState().archived).toEqual([other.id]);
  });

  it('retains local archiving when both native commands are missing', async () => {
    await mount();
    await toggle();
    expect(loadSessionState().archived).toEqual([active.id]);
    expect(container.querySelector('.composer-dock textarea')).not.toBeNull();
  });
});
