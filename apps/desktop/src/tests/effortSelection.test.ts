// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { setReasoningEffort, type AgentEvent, type WorkspaceSnapshot } from '../contract';
import { draftStorageKey, loadPromptHistory, saveDrafts } from '../lib/drafts';
import { loadQueueStore } from '../lib/followups';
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

  it('checks the generation, both model identities and the effective provider at click and completion', () => {
    const replaced = { ...owner, created_at: owner.created_at + 1 };
    const switched = { ...owner, model_id: 'another' };
    const route = custom.models[1];
    const changed = { ...route, provider: 'substitute' };
    for (const session of [replaced, switched]) {
      expect(ownsEffortSelection({ ...active, activeSession: session }, selection)).toBe(false);
      expect(applyEffortSelection(active, selection, { ...reply, session, sessions: [session] })).toBe(active);
      expect(applyEffortSelection(active, selection, { ...reply, sessions: [session] })).toBe(active);
    }
    expect(applyEffortSelection(active, selection, { ...reply, base_model_id: 'another' })).toBe(active);
    for (const models of [[], [changed], [route, changed], [route, route],
      [{ ...route, reasoning_variants: route.reasoning_variants.filter((v) => v.id !== 'low') }]]) {
      expect(ownsEffortSelection({ ...active, models }, selection)).toBe(false);
      expect(applyEffortSelection(active, selection, { ...reply, models })).toBe(active);
    }
    const draft = { ...active, activeSession: null, activeSessionId: null, draftModelId: owner.model_id };
    const pending = { ...effortOwner(draft), effort: 'low' as const };
    expect(ownsEffortSelection({ ...draft, draftModelId: 'another' }, pending)).toBe(false);
    expect(applyEffortSelection(draft, pending, { ...reply, session: null, base_model_id: 'another' })).toBe(draft);
  });

  it('rejects conflicting options but keeps coherent refreshes and newer catalog metadata', () => {
    const route = custom.models[1];
    const variants = route.reasoning_variants;
    for (const options of [
      [variants[0], variants[1], variants[1]], [variants[0], { ...variants[1], label: 'High' }],
      variants.slice(1), variants.slice(0, 2), [variants[0], variants[2], variants[1]],
    ]) {
      expect(ownsEffortSelection({ ...active, reasoningVariants: options }, selection)).toBe(false);
      expect(applyEffortSelection(active, selection, { ...reply, reasoning_variants: options })).toBe(active);
    }
    const latest = { ...active, models: [{ ...route, context_window: 8192 }] };
    const accepted = applyEffortSelection(latest, selection, reply);
    expect(accepted.reasoningEffort).toBe('low');
    expect(accepted.models).toBe(latest.models);
    const reduced = variants.slice(0, 3);
    const next = applyEffortSelection(latest, selection, {
      ...reply, reasoning_variants: reduced, models: [{ ...route, reasoning_variants: reduced }],
    });
    expect(next.reasoningEffort).toBe('low');
    expect(next.models).toEqual([{ ...latest.models[0], reasoning_variants: reduced }]);
    expect(ownsEffortSelection(next, { ...effortOwner(next), effort: 'medium' })).toBe(true);
    expect(ownsEffortSelection(next, { ...effortOwner(next), effort: 'high' })).toBe(false);
  });

  it('keeps a saved but unavailable model separate from a displayed Build fallback', () => {
    const session = { ...owner, model_id: 'missing' };
    const source = { ...build, session, sessions: [session] };
    const board = stateFromSnapshot(source);
    const pending = { ...effortOwner(board), effort: 'low' as const };
    const applied = applyEffortSelection(board, pending, { ...source, reasoning_effort: 'low' });
    expect(applied.reasoningEffort).toBe('low');
    expect(applied.activeSession).toBe(board.activeSession);
    expect(applied.modelFallback?.saved).toBe('missing');
    expect(applyEffortSelection(board, pending, { ...build, reasoning_effort: 'low' })).toBe(board);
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
    const rowTarget = custom.sessions.find(chat => chat.id === id)!;
    expect(bridge.invoke).toHaveBeenCalledWith('load_session', {
      sessionId: id, target: { workspace: custom.workspace_path, created_at: rowTarget.created_at, parent_id: rowTarget.parent_id },
    });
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

  it('reports an unconfirmed reply once and allows a fresh choice for the same owner', async () => {
    let finish!: (value: WorkspaceSnapshot) => void;
    bridge.select.mockReturnValueOnce(new Promise<WorkspaceSnapshot>((resolve) => { finish = resolve; }))
      .mockResolvedValueOnce({ ...reply, reasoning_effort: 'high' });
    await mount();
    await pick('Low');
    expect(picker().disabled).toBe(true);
    await act(async () => finish({ ...reply, session: { ...owner, created_at: owner.created_at + 1 } }));
    expect(picker().textContent).toBe('Default');
    expect(picker().disabled).toBe(false);
    expect(container.textContent).toContain('The chat or reasoning options changed.');
    expect(container.textContent).not.toContain('Reasoning variant: Low.');
    await pick('High');
    expect(picker().textContent).toBe('High');
    expect(container.textContent).not.toContain('The chat or reasoning options changed.');
    expect(container.textContent).toContain('Reasoning variant: High.');
    expect(bridge.select.mock.calls).toEqual([[{ effort: 'low', target }], [{ effort: 'high', target }]]);
  });

  it('keeps the open dropdown above a recent confirmation and restores notification order on Escape', async () => {
    const { readFileSync } = await import('node:fs' as string) as { readFileSync(path: string, encoding: 'utf8'): string };
    const { resolve } = await import('node:path' as string) as { resolve(...parts: string[]): string };
    const css = (name: string) => readFileSync(resolve(expect.getState().testPath!, '../../styles/' + name), 'utf8');
    const style = document.createElement('style');
    const rules = /^(?:\.dropdown-menu|\.toast-stack|body:has\([^\n]*\) \.toast-stack:not\(\[inert\]\))\s*\{[^}]*\}/gm;
    style.textContent = ((css('theme.css') + '\n' + css('workbench.css')).match(rules) ?? []).join('\n');
    document.head.appendChild(style);
    try {
      bridge.select.mockResolvedValueOnce(reply);
      await mount();
      await pick('Low');
      const stack = container.querySelector<HTMLElement>('.toast-stack')!;
      expect(stack.textContent).toContain('Reasoning variant: Low.');
      const z = (element: HTMLElement) => Number(getComputedStyle(element).zIndex);
      const normal = z(stack);
      await act(async () => picker().click());
      const menu = document.querySelector<HTMLElement>('body > .dropdown-menu[role="listbox"]')!;
      expect(z(stack)).toBeLessThan(z(menu));
      expect(z(menu)).toBeLessThan(normal);
      await act(async () => {
        picker().dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
      });
      expect(menu.isConnected).toBe(false);
      expect(z(stack)).toBe(normal);
      expect(document.activeElement).toBe(picker());
      expect(bridge.select).toHaveBeenCalledOnce();
    } finally {
      style.remove();
    }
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
    expect(container.textContent).not.toContain('The chat or reasoning options changed.');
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

  async function typeCommand(text: string) {
    const input = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(input, text);
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    return input;
  }

  async function submitCommand(input: HTMLTextAreaElement, key = 'Enter', altKey = false) {
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key, altKey, bubbles: true, cancelable: true }));
    });
  }

  function expectLocalAction() {
    expect(bridge.invoke.mock.calls.filter(([cmd]) =>
      ['send_prompt', 'send_prompt_to_session', 'steer_prompt', 'invoke_mcp_prompt', 'cancel_turn'].includes(cmd)))
      .toEqual([]);
    expect(loadQueueStore()).toEqual({});
    expect(loadPromptHistory()).toEqual([]);
  }

  it('cycles and targets a primary through the slash row, Send and dismissed keyboard paths', async () => {
    await mount({ running_session_ids: [other.id], running_session_id: other.id });
    bridge.change.mockResolvedValueOnce(build).mockResolvedValueOnce(custom).mockResolvedValueOnce(build);
    await typeCommand('/agent');
    expect(container.querySelector('.composer-popup-row.is-active')?.textContent).toContain('/agent');
    await click('.composer-popup-row.is-active');
    expect(draft()).toBe('');
    expect(agent().dataset.agent).toBe('build');
    await typeCommand('/agent coach');
    await click('[aria-label="Send prompt"]');
    expect(draft()).toBe('');
    const input = await typeCommand('/agent');
    await submitCommand(input, 'Escape');
    await submitCommand(input, 'Enter', true);
    expect(bridge.change).toHaveBeenCalledTimes(2);
    expect(draft()).toBe('/agent');
    expectLocalAction();
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent('keyup', { key: 'Enter', altKey: true, bubbles: true }));
      input.dispatchEvent(new KeyboardEvent('keyup', { key: 'Escape', bubbles: true }));
    });
    await submitCommand(input, 'Enter', true);
    expect(bridge.change.mock.calls).toEqual([
      ['set_agent', { agentId: 'build', target }],
      ['set_agent', { agentId: 'coach', target: { ...target, agent: 'build', model: owner.model_id } }],
      ['set_agent', { agentId: 'build', target }],
    ]);
    expectLocalAction();
  });

  it('applies /agent to the unsent draft and preserves a subsequent edit during the request', async () => {
    await mount({ session: null });
    let finish!: (value: WorkspaceSnapshot) => void;
    bridge.change.mockImplementationOnce(() => new Promise((done) => { finish = done; }));
    const input = await typeCommand('/agent build');
    await submitCommand(input);
    expect(bridge.change).toHaveBeenCalledWith('set_agent', { agentId: 'build', target: { ...target, session_id: null } });
    await typeCommand('New work');
    await act(async () => finish({ ...build, session: null }));
    expect(agent().dataset.agent).toBe('build');
    expect(draft()).toBe('New work');
    expectLocalAction();
  });

  it.each([owner.id, worker.id])('never queues or steers a local slash action while %s runs', async (id) => {
    await mount({ busy: id === owner.id, running_session_id: id, running_session_ids: [id] });
    for (const command of ['/agent', '/agent build', '/rename Different', '/model', '/reload']) {
      const input = await typeCommand(command);
      await submitCommand(input);
      await submitCommand(input, 'Enter', true);
      expect(draft()).toBe(command);
    }
    expect(bridge.change).not.toHaveBeenCalled();
    expect(bridge.invoke.mock.calls.filter(([cmd]) => ['rename_session', 'reload_workspace'].includes(cmd))).toEqual([]);
    expect(container.querySelector('.model-picker-action')).toBeNull();
    expectLocalAction();
  });

  it('refuses unknown agents, hidden workers and unsupported inline arguments without a fallback', async () => {
    await mount({ agents: [{ ...custom.agents![0], name: 'research', mode: 'subagent' }, ...custom.agents!] });
    for (const command of ['/agent missing', '/agent research', '/agent build extra', '/model invalid',
      '/fast now', '/terminal command', '/new hello', '/rename first\nsecond', '/rename hi\u202etest']) {
      await submitCommand(await typeCommand(command));
      expect(draft()).toBe(command);
    }
    expect(bridge.change).not.toHaveBeenCalled();
    expect(bridge.invoke.mock.calls.filter(([cmd]) => ['rename_session', 'begin_new_thread'].includes(cmd))).toEqual([]);
    expectLocalAction();
  });

  it('does not clear rejected /agent text or apply a late result after leaving and returning', async () => {
    await mount();
    bridge.change.mockRejectedValueOnce(Error('agent unavailable'));
    const input = await typeCommand('/agent build');
    await submitCommand(input);
    expect(draft()).toBe('/agent build');
    let finish!: (value: WorkspaceSnapshot) => void;
    bridge.change.mockImplementationOnce(() => new Promise((done) => { finish = done; }));
    await submitCommand(input);
    await open(other.id);
    await open(owner.id);
    await act(async () => finish(build));
    expect(agent().dataset.agent).toBe('coach');
    expect(draft()).toBe('/agent build');
    expectLocalAction();
  });

  it('does not apply a delayed ordinary rename after leaving and reopening the same chat', async () => {
    await mount();
    const original = bridge.invoke.getMockImplementation()!;
    let finish!: (value: WorkspaceSnapshot) => void;
    bridge.invoke.mockImplementation(async (command, ...args) => command === 'rename_session'
      ? new Promise((done) => { finish = done; }) : original(command, ...args));
    await shortcut('r', 'KeyR');
    const title = container.querySelector<HTMLInputElement>('#rename-title-input')!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(title, 'Delayed title');
      title.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await click('.rename-dialog [type=submit]');
    expect(bridge.invoke).toHaveBeenCalledWith('rename_session', {
      title: 'Delayed title',
      expected: { workspace: target.workspace, session_id: owner.id, created_at: owner.created_at, title: owner.title },
    });
    await open(other.id);
    await open(owner.id);
    await shortcut('r', 'KeyR');
    await act(async () => finish({ ...custom, session: { ...owner, title: 'Delayed title' } }));
    expect(container.querySelector<HTMLInputElement>('#rename-title-input')?.value).toBe(owner.title);
    expect(container.textContent).not.toContain('Delayed title');
    expectLocalAction();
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

describe('rendered reasoning receipts', () => {
  it('binds each choice to the latest applied reply while preserving the original effort target', async () => {
    const picker = { owner: 'a'.repeat(64), catalog: 'b'.repeat(64) };
    const selected = { ...picker, owner: 'c'.repeat(64) };
    const board = stateFromSnapshot({ ...custom, picker });
    const request = { ...effortOwner(board), effort: 'low' as const };
    bridge.invoke.mockReset().mockResolvedValue({ ...reply, picker: selected });
    const result = await setReasoningEffort(request.effort, request.target, request.picker);
    expect(bridge.invoke.mock.calls).toEqual([['set_reasoning_effort', { effort: 'low', target, picker }]]);
    expect(ownsEffortSelection(board, request)).toBe(true);
    expect(ownsEffortSelection(board, selection)).toBe(false);
    for (const bad of [null, undefined, picker, { ...selected, catalog: 'd'.repeat(64) }]) {
      expect(applyEffortSelection(board, request, { ...reply, picker: bad })).toBe(board);
    }
    const moved = stateFromSnapshot({ ...custom, picker: { ...picker, catalog: 'd'.repeat(64) } }, board);
    expect(ownsEffortSelection(moved, request)).toBe(false);
    expect(applyEffortSelection(moved, request, result)).toBe(moved);
    const updated = applyEffortSelection(board, request, result);
    expect(updated.reasoningEffort).toBe('low');
    expect(effortOwner(updated).picker).toEqual(selected);
    expect(ownsEffortSelection(updated, request)).toBe(false);
  });
});
