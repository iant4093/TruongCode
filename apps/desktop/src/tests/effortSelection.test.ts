// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { setReasoningEffort, type AgentEvent, type WorkspaceSnapshot } from '../contract';
import { draftStorageKey, saveDrafts } from '../lib/drafts';
import { draftAt, loadWorkspaceDrafts, saveWorkspaceDrafts } from '../lib/workspaceDrafts';
import {
  applyEffortSelection, effortDisabledReason, effortOwner, ownsEffortSelection,
} from '../lib/effortSelection';
import { stateFromSnapshot } from '../lib/workbench';
import { CHILD_SESSION_ID, model, session, SESSION_ID, SESSION_ID_2, snapshot, userMessage } from './fixtures';

const bridge = vi.hoisted(() => ({
  invoke: vi.fn(),
  select: vi.fn(),
  change: vi.fn(),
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

const owner = session({ title: 'First chat' });
const other = session({ id: SESSION_ID_2, title: 'Other chat' });
const worker = session({ id: CHILD_SESSION_ID, parent_id: owner.id });
const custom = snapshot({
  workspace_path: 'C:/Workspace/demo',
  agent: 'coach', model_id: 'override', base_model_id: owner.model_id,
  agents: [{ name: 'coach', description: 'Coach', scope: 'global', mode: 'primary', model: 'override', tools: 'all' }],
  models: [model(), model({ id: 'override' })],
  session: owner, sessions: [owner, other, worker],
});
const target = { session_id: SESSION_ID, workspace: 'C:/Workspace/demo', agent: 'coach', model: 'override' };
const build = { ...custom, agent: 'build', model_id: owner.model_id };
const active = stateFromSnapshot(custom);
const selection = { ...effortOwner(active), effort: 'low' as const };
const reply: WorkspaceSnapshot = { ...custom, reasoning_effort: 'low' };

describe('reasoning effort ownership', () => {
  it('sends the effective primary, explicit new-thread null and the legacy argument shape', async () => {
    bridge.invoke.mockReset().mockResolvedValue(reply);
    const draft = stateFromSnapshot({ ...custom, session: null });
    await setReasoningEffort('low', selection.target);
    await setReasoningEffort('default', effortOwner(draft).target);
    await setReasoningEffort(null);
    expect(bridge.invoke.mock.calls).toEqual([
      ['set_reasoning_effort', { effort: 'low', target }],
      ['set_reasoning_effort', { effort: null, target: { ...target, session_id: null } }],
      ['set_reasoning_effort', { effort: null }],
    ]);
  });

  it('requires a coherent idle primary and excludes its running commands only', () => {
    expect(ownsEffortSelection(active, selection)).toBe(true);
    for (const patch of [
      { activeSession: null }, { activeSessionId: null }, { activeSession: other },
      { activeSession: worker, activeSessionId: worker.id }, { agent: 'build' },
      { workspacePath: '/other' }, { modelId: owner.model_id }, { busy: true }, { cancelling: true },
      { runningSessionId: SESSION_ID }, { runningSessionIds: [worker.id] },
      { reasoningEffort: 'high' as const }, { reasoningVariants: active.reasoningVariants.slice(2) },
    ]) expect(ownsEffortSelection({ ...active, ...patch }, selection)).toBe(false);
    expect(ownsEffortSelection(active, { ...selection, effort: null })).toBe(false);
    expect(effortDisabledReason({ ...active, runningSessionIds: [other.id] })).toBeUndefined();
  });

  it('adopts only matching effort settings and leaves local transcript and background jobs intact', () => {
    const board = { ...active, runningSessionIds: [other.id] };
    const accepted = applyEffortSelection(board, selection, {
      ...reply, sessions: [], messages: [userMessage('old', 'stale transcript')], warnings: ['Updated'],
    });
    expect(accepted).toEqual({ ...board, reasoningEffort: 'low', warnings: ['Updated'] });
    expect(accepted.turns).toBe(board.turns);
    expect(accepted.runningSessionIds).toBe(board.runningSessionIds);
    expect(applyEffortSelection(accepted, selection, reply)).toBe(accepted);
    for (const patch of [
      { session: other }, { session: null }, { session: { ...owner, parent_id: other.id } },
      { workspace_path: 'D:/work' }, { model_id: owner.model_id }, { agent: 'build' },
      { reasoning_effort: null }, { reasoning_variants: [] }, { busy: true },
      { running_session_ids: [owner.id] }, { running_session_id: worker.id },
    ]) expect(applyEffortSelection(board, selection, { ...reply, ...patch })).toBe(board);
    for (const patch of [{ cancelling: true }, { activeSessionId: other.id }, { agent: 'editor' }]) {
      const live = { ...board, ...patch };
      expect(applyEffortSelection(live, selection, reply)).toBe(live);
    }
  });
});

describe('desktop reasoning controls', () => {
  let root: Root;
  let container: HTMLDivElement;
  let displayed: WorkspaceSnapshot;
  beforeEach(() => {
    vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
    vi.stubGlobal('matchMedia', () => ({
      matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn(),
    }));
    Element.prototype.scrollIntoView = vi.fn();
    localStorage.clear();
    bridge.event = null;
    bridge.select.mockReset();
    bridge.change.mockReset();
    bridge.invoke.mockReset().mockImplementation(async (command: string, args) => {
      switch (command) {
        case 'bootstrap': return displayed;
        case 'set_reasoning_effort': return bridge.select(args);
        case 'cancel_turn': return true;
        case 'restore_new_thread_selection':
        case 'set_agent':
        case 'set_model': return bridge.change(command, args);
        case 'begin_new_thread':
          displayed = { ...build, session: null };
          return displayed;
        case 'load_session':
          displayed = { ...custom, session: args.sessionId === owner.id ? owner : other };
          return displayed;
        case 'get_home_overview': return { workspace_path: displayed.workspace_path, sessions: [], projects: [] };
        case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
        case 'list_empty_sessions':
        case 'list_projects':
        case 'pending_questions':
        case 'pending_secret_requests': return [];
        default: throw new Error('Unexpected native request ' + command);
      }
    });
    container = document.createElement('div');
    document.body.appendChild(container);
    root = createRoot(container);
  });
  afterEach(() => {
    act(() => root.unmount());
    container.remove();
    localStorage.clear();
    vi.unstubAllGlobals();
  });

  async function mount(patch: Partial<WorkspaceSnapshot> = {}) {
    displayed = { ...custom, ...patch };
    await act(async () => root.render(createElement(App)));
  }

  const picker = () => container.querySelector<HTMLButtonElement>('[aria-label="Reasoning variant"]')!;
  const cycleRow = () => container.querySelector<HTMLElement>('.palette-command-row[aria-label="Cycle reasoning variant"]')!;
  async function key(key: string, repeat = false) {
    const event = new KeyboardEvent('keydown', {
      key, code: 'Key' + key.toUpperCase(), ctrlKey: true, shiftKey: true,
      cancelable: true, bubbles: true, repeat,
    });
    await act(async () => { window.dispatchEvent(event); });
    return event;
  }
  async function pick(label: string) {
    await act(async () => picker().click());
    const options = Array.from(document.querySelectorAll<HTMLElement>('[role="option"]'));
    await act(async () => options.find((option) => option.textContent === label)!.click());
  }
  async function open(id: string) {
    const row = container.querySelector<HTMLButtonElement>('button[data-session-id="' + id + '"]')!;
    await act(async () => row.click());
    expect(bridge.invoke).toHaveBeenCalledWith('load_session', { sessionId: id });
  }

  it('binds both shortcut routes and the dropdown to the displayed custom model', async () => {
    await mount({ running_session_ids: [other.id], running_session_id: other.id });
    bridge.select.mockImplementation(({ effort }) => ({ ...custom, reasoning_effort: effort }));
    await key('d', true);
    expect(bridge.select).not.toHaveBeenCalled();
    expect((await key('d')).defaultPrevented).toBe(true);
    expect(picker().textContent).toBe('Low');
    await key('k');
    await act(async () => cycleRow().click());
    expect(picker().textContent).toBe('Medium');
    await pick('Default');
    expect(bridge.select.mock.calls).toEqual([
      [{ effort: 'low', target }], [{ effort: 'medium', target }], [{ effort: null, target }],
    ]);
  });

  it('targets an unsent chat explicitly without creating a session', async () => {
    await mount({ session: null });
    bridge.select.mockResolvedValue({ ...reply, session: null });
    await pick('Low');
    expect(bridge.select).toHaveBeenCalledWith({ effort: 'low', target: { ...target, session_id: null } });
    expect(picker().textContent).toBe('Low');
    expect(bridge.invoke.mock.calls.some(([name]) => name === 'new_session')).toBe(false);
  });

  it('blocks the picker, keyboard and palette during a turn and cancellation, then accepts an idle click', async () => {
    await mount({ busy: true, running_session_id: owner.id, running_session_ids: [owner.id] });
    expect(picker().disabled).toBe(true);
    await key('d');
    await key('k');
    expect(cycleRow().getAttribute('aria-disabled')).toBe('true');
    expect(cycleRow().textContent).toContain('Finish the running turn first');
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    });
    expect(bridge.invoke.mock.calls.some(([name]) => name === 'cancel_turn')).toBe(false);
    await act(async () => container.querySelector<HTMLButtonElement>('button[aria-label="Stop"]')!.click());
    expect(container.querySelector('[aria-label="Stopping…"]')).not.toBeNull();
    expect(picker().disabled).toBe(true);
    await key('d');
    expect(bridge.select).not.toHaveBeenCalled();
    expect(bridge.invoke.mock.calls.filter(([name]) => name === 'cancel_turn')).toHaveLength(1);
    displayed = custom;
    await act(async () => bridge.event?.({
      payload: { type: 'turn_finished', session_id: owner.id, reason: 'cancelled', steps: 1 },
    }));
    expect(picker().disabled).toBe(false);
    bridge.select.mockResolvedValue(reply);
    await pick('Low');
    expect(bridge.select.mock.calls).toEqual([[{ effort: 'low', target }]]);
    expect(picker().textContent).toBe('Low');
  });

  it.each(['success', 'error'])('ignores a late %s even after returning to the same chat', async (outcome) => {
    saveDrafts({ [draftStorageKey(owner.id)]: 'Keep this draft', [draftStorageKey(other.id)]: 'Other draft' });
    await mount();
    let first!: (value: WorkspaceSnapshot) => void;
    let fail!: (error: Error) => void;
    let second!: (value: WorkspaceSnapshot) => void;
    bridge.select.mockImplementationOnce(() => new Promise<WorkspaceSnapshot>((resolve, reject) => {
      first = resolve; fail = reject;
    })).mockImplementationOnce(() => new Promise<WorkspaceSnapshot>((resolve) => { second = resolve; }));
    await key('d');
    expect(picker().disabled).toBe(true);
    await key('d');
    expect(bridge.select).toHaveBeenCalledTimes(1);
    await open(other.id);
    expect(picker().disabled).toBe(false);
    expect(container.querySelector<HTMLTextAreaElement>('.composer-dock textarea')?.value).toBe('Other draft');
    await open(owner.id);
    await pick('High');
    expect(bridge.select.mock.calls).toEqual([[{ effort: 'low', target }], [{ effort: 'high', target }]]);
    await act(async () => {
      if (outcome === 'success') first(reply);
      else fail(new Error('Superseded effort request'));
    });
    expect(picker().disabled).toBe(true);
    expect(container.textContent).not.toContain('Superseded effort request');
    expect(container.textContent).not.toContain('Reasoning variant: Low.');
    await act(async () => second({ ...reply, reasoning_effort: 'high' }));
    expect(picker().textContent).toBe('High');
    expect(container.querySelector<HTMLTextAreaElement>('.composer-dock textarea')?.value).toBe('Keep this draft');
  });

  const agent = () => container.querySelector<HTMLButtonElement>('.composer-agent-trigger')!;
  const modelButton = () => container.querySelector<HTMLButtonElement>('.composer-model-trigger')!;
  const draft = () => container.querySelector<HTMLTextAreaElement>('.composer-input')!.value;
  const click = async (selector: string) =>
    act(async () => container.querySelector<HTMLButtonElement>(selector)!.click());
  async function shortcut(key: string, code: string) {
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key, code, ctrlKey: true, bubbles: true, cancelable: true }));
    });
  }
  async function chooseModel(id: string) {
    await click('.composer-model-trigger');
    await click('[data-model-id="' + id + '"]');
  }

  it('keeps the custom agent for effort and resets it on a deliberate same-model pick', async () => {
    saveDrafts({ [draftStorageKey(owner.id)]: 'Current draft' });
    await mount();
    bridge.select.mockResolvedValue(reply);
    await pick('Low');
    expect(agent().dataset.agent).toBe('coach');
    expect(bridge.change).not.toHaveBeenCalled();
    bridge.change.mockResolvedValue({
      ...custom, agent: 'build', base_model_id: 'override', session: { ...owner, model_id: 'override' },
    });
    await chooseModel('override');
    expect(bridge.change.mock.calls).toEqual([['set_model', { modelId: 'override', target }]]);
    expect(agent().dataset.agent).toBe('build');
    expect(draft()).toBe('Current draft');
  });

  it('binds the custom agent picker and keyboard cycle to the latest effective model', async () => {
    await mount();
    bridge.change.mockResolvedValueOnce(build).mockResolvedValueOnce(custom);
    await click('.composer-agent-trigger');
    await click('[data-agent-option="build"]');
    expect(agent().dataset.agent).toBe('build');
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', {
        key: '.', code: 'Period', repeat: true, ctrlKey: true, bubbles: true, cancelable: true,
      }));
    });
    expect(bridge.change).toHaveBeenCalledTimes(1);
    await shortcut('.', 'Period');
    expect(agent().dataset.agent).toBe('coach');
    expect(bridge.change.mock.calls).toEqual([
      ['set_agent', { agentId: 'build', target }],
      ['set_agent', { agentId: 'coach', target: { ...target, agent: 'build', model: owner.model_id } }],
    ]);
  });

  it.each([owner.id, worker.id])('never changes a model or agent during a turn in %s', async (id) => {
    await mount({ busy: id === owner.id, running_session_id: id, running_session_ids: [id] });
    expect(agent().disabled).toBe(true);
    expect(modelButton().disabled).toBe(true);
    await shortcut('.', 'Period');
    await shortcut("'", 'Quote');
    expect(container.querySelector('.model-picker-action')).toBeNull();
    expect(bridge.change).not.toHaveBeenCalled();
    expect(bridge.invoke.mock.calls.some(([name]) => name === 'cancel_turn')).toBe(false);
  });

  it.each(['model', 'agent'])('drops a superseded %s reply after switching away and back', async (kind) => {
    saveDrafts({ [draftStorageKey(owner.id)]: 'Preserved draft' });
    await mount();
    let finish!: (value: WorkspaceSnapshot) => void;
    let latest!: (value: WorkspaceSnapshot) => void;
    bridge.change.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }))
      .mockImplementationOnce(() => new Promise((resolve) => { latest = resolve; }));
    if (kind === 'agent') await shortcut('.', 'Period');
    else await chooseModel(owner.model_id);
    expect(bridge.change).toHaveBeenCalledTimes(1);
    await open(other.id);
    await open(owner.id);
    await shortcut('.', 'Period');
    expect(bridge.change).toHaveBeenCalledTimes(2);
    await act(async () => finish(build));
    expect(agent().dataset.agent).toBe('coach');
    expect(agent().disabled).toBe(true);
    expect(draft()).toBe('Preserved draft');
    await act(async () => latest(build));
    expect(agent().dataset.agent).toBe('build');
    expect(agent().disabled).toBe(false);
  });

  it('restores a saved draft base and custom primary in one bound display change', async () => {
    const meta = { modelId: 'override', baselineModelId: owner.model_id, agent: 'coach' };
    saveWorkspaceDrafts({ entries: [{ workspace: target.workspace, text: 'New draft', choice: meta }] });
    await mount();
    bridge.change.mockResolvedValueOnce({ ...custom, session: null, base_model_id: 'override' });
    await shortcut('t', 'KeyT');
    const initial = { ...target, session_id: null, agent: 'build', model: owner.model_id };
    expect(bridge.change.mock.calls).toEqual([
      ['restore_new_thread_selection', { selection: { model_id: 'override', agent: 'coach' }, target: initial }],
    ]);
    expect(draft()).toBe('New draft');
    expect(draftAt(loadWorkspaceDrafts(), target.workspace)?.choice).toEqual(meta);
  });

  it('does not write a custom model as the global default when the draft base is unchanged', async () => {
    const meta = { modelId: owner.model_id, baselineModelId: owner.model_id, agent: 'coach' };
    saveWorkspaceDrafts({ entries: [{ workspace: target.workspace, text: 'Another draft', choice: meta }] });
    await mount();
    bridge.change.mockResolvedValue({ ...custom, session: null });
    await shortcut('t', 'KeyT');
    expect(bridge.change.mock.calls).toEqual([
      ['restore_new_thread_selection', {
        selection: { model_id: owner.model_id, agent: 'coach' },
        target: { ...target, session_id: null, agent: 'build', model: owner.model_id },
      }],
    ]);
    expect(agent().dataset.agent).toBe('coach');
    expect(draftAt(loadWorkspaceDrafts(), target.workspace)?.choice).toEqual(meta);
    expect(draft()).toBe('Another draft');
  });

  it('discards a delayed atomic draft restore after a saved chat takes ownership', async () => {
    saveDrafts({ [draftStorageKey(other.id)]: 'Other chat text' });
    const meta = { modelId: 'override', baselineModelId: owner.model_id, agent: 'coach' };
    saveWorkspaceDrafts({ entries: [{ workspace: target.workspace, text: 'Draft text', choice: meta }] });
    await mount();
    let finish!: (value: WorkspaceSnapshot) => void;
    bridge.change.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
    await shortcut('t', 'KeyT');
    expect(bridge.change).toHaveBeenCalledTimes(1);
    expect(draftAt(loadWorkspaceDrafts(), target.workspace)?.choice).toEqual(meta);
    await open(other.id);
    await act(async () => finish({ ...custom, session: null, base_model_id: 'override' }));
    expect(bridge.change).toHaveBeenCalledTimes(1);
    expect(draft()).toBe('Other chat text');
    expect(draftAt(loadWorkspaceDrafts(), target.workspace)?.choice).toEqual(meta);
  });
});
