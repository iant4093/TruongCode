// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { NewThreadSelection, WorkspaceSnapshot } from '../contract';
import { ACCESS_MODE_STORAGE_KEY, loadAccessModes } from '../lib/accessMode';
import { DRAFTS_STORAGE_KEY, loadDrafts } from '../lib/drafts';
import { FOLLOWUPS_STORAGE_KEY, loadQueueStore } from '../lib/followups';
import { NEW_THREAD_DRAFT_STORAGE_KEY } from '../lib/newThreadDraft';
import { draftAt, loadWorkspaceDrafts, saveWorkspaceDrafts } from '../lib/workspaceDrafts';
import { model, session, snapshot, SESSION_ID, SESSION_ID_2 } from './fixtures';

const bridge = vi.hoisted(() => ({ invoke: vi.fn(), send: vi.fn(), restore: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: bridge.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const alpha = '/work/alpha';
const bravo = '/work/bravo';
const queue = [{ id: 'first', text: 'Review the notes', createdAt: 10 }];
const choice = {
  agent: 'coach', modelId: 'base', baselineModelId: 'base',
  effectiveModelId: 'special', effort: 'default' as const,
};

function pending(workspace = alpha, patch: Partial<WorkspaceSnapshot> = {}) {
  return snapshot({
    workspace_path: workspace, session: null, sessions: [], model_id: 'base', base_model_id: 'base',
    models: [model({ id: 'base' }), model({ id: 'special' })],
    agents: [{ name: 'coach', model: 'special', scope: 'global', tools: 'all', mode: 'primary', description: 'Coach' }],
    ...patch,
  });
}

let displayed: WorkspaceSnapshot;
let container: HTMLDivElement;
let root: Root;
const initialScroll = Element.prototype.scrollIntoView;
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  displayed = pending();
  bridge.restore.mockReset().mockImplementation((selection: NewThreadSelection) => {
    displayed = {
      ...displayed,
      base_model_id: selection.model_id,
      agent: selection.agent,
      model_id: selection.agent === 'coach' ? 'special' : selection.model_id,
      reasoning_effort: selection.effort === 'default' ? null : selection.effort ?? null,
    };
    return displayed;
  });
  bridge.send.mockReset().mockResolvedValue({ session_id: SESSION_ID, created_workspace: alpha });
  bridge.invoke.mockReset().mockImplementation(async (name: string, args) => {
    switch (name) {
      case 'bootstrap': return displayed;
      case 'restore_new_thread_selection': return bridge.restore(args.selection);
      case 'set_reasoning_effort': return { ...displayed, reasoning_effort: args.effort };
      case 'send_prompt': return bridge.send();
      case 'open_workspace':
        displayed = pending(args.path);
        return displayed;
      case 'begin_new_thread':
        displayed = pending(displayed.workspace_path);
        return displayed;
      case 'get_home_overview': return { workspace_path: displayed.workspace_path, sessions: [], projects: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects':
        return [alpha, bravo].map((path) => ({ path, name: path.split('/').at(-1), session_count: 2, updated_at: 33 }));
      case 'list_empty_sessions':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw Error('Unexpected native request ' + name);
    }
  });
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = initialScroll;
  vi.unstubAllGlobals();
  localStorage.clear();
});

const input = () => container.querySelector<HTMLTextAreaElement>('.composer-input')!;
const queueView = () => container.querySelector('[data-testid="followup-queue"]');
const access = () => container.querySelector<HTMLElement>('.composer-access-trigger')?.dataset.accessMode;
const agent = () => container.querySelector<HTMLElement>('.composer-agent-trigger')?.dataset.agent;
const calls = (name: string) => bridge.invoke.mock.calls.filter(([cmd]) => name === cmd);
const mount = async () => act(async () => root.render(createElement(App)));
const click = async (selector: string) => act(async () => container.querySelector<HTMLElement>(selector)!.click());
const button = async (label: string) => act(async () =>
  Array.from(document.querySelectorAll('button')).find((entry) => entry.textContent === label)!.click());
async function project(workspace: string) {
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'o', code: 'KeyO', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
    }));
  });
  await click('.palette-project-row[data-path="' + workspace + '"]');
  expect(bridge.invoke).toHaveBeenCalledWith('open_workspace', { path: workspace });
}
async function type(text: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(input(), text);
    input().dispatchEvent(new Event('input', { bubbles: true }));
  });
}
async function enter(altKey = false) {
  await act(async () => {
    input().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true, altKey }));
  });
}
function expectNoSideEffects() {
  expect(bridge.invoke.mock.calls.filter(([cmd]) =>
    ['set_model', 'set_agent', 'send_prompt', 'send_prompt_to_session', 'steer_prompt', 'new_session', 'cancel_turn']
      .includes(cmd))).toEqual([]);
}

describe('pending project drafts', () => {
  it('swaps text, queue, access and effort before painting another blank project', async () => {
    saveWorkspaceDrafts({ entries: [
      { workspace: alpha, text: 'Alpha only', queue, choice, access: 'acceptEdits' },
      { workspace: bravo, text: 'Bravo only' },
    ] });
    await mount();
    expect(input().value).toBe('Alpha only');
    expect(access()).toBe('acceptEdits');
    expect(agent()).toBe('coach');
    expect(queueView()?.textContent).toContain(queue[0]!.text);
    const expected = ['restore_new_thread_selection', {
      target: { workspace: alpha, session_id: null, agent: 'build', model: 'base' },
      selection: { agent: 'coach', model_id: 'base', effective_model_id: 'special', effort: 'default' },
    }];
    expect(calls('restore_new_thread_selection')).toEqual([expected]);
    await type('Alpha edited');
    await project(bravo);
    expect(input().value).toBe('Bravo only');
    expect(queueView()).toBeNull();
    expect(agent()).toBe('build');
    expect(access()).toBe('ask');
    expect(container.textContent).not.toContain('Alpha edited');
    await type('Bravo edited');
    await project(alpha);
    expect(input().value).toBe('Alpha edited');
    expect(access()).toBe('acceptEdits');
    expect(queueView()?.textContent).toContain(queue[0]!.text);
    expect(calls('restore_new_thread_selection')).toEqual([expected, expected]);
    expect(draftAt(loadWorkspaceDrafts(), bravo)?.text).toBe('Bravo edited');
    expect(loadDrafts().new).toBeUndefined();
    expect(loadQueueStore().new).toBeUndefined();
    expect(loadAccessModes().new).toBeUndefined();
    expectNoSideEffects();
  });

  it('requires a destination confirmation for old text and strips overrides, access and provider choices', async () => {
    localStorage.setItem(DRAFTS_STORAGE_KEY, JSON.stringify({ version: 1, drafts: { new: 'Private note' } }));
    localStorage.setItem(FOLLOWUPS_STORAGE_KEY, JSON.stringify({
      version: 1, queues: { new: [{ ...queue[0], overrides: { agent: 'coach', subtask: true } }] },
    }));
    localStorage.setItem(ACCESS_MODE_STORAGE_KEY, JSON.stringify({ new: 'acceptAll' }));
    localStorage.setItem(NEW_THREAD_DRAFT_STORAGE_KEY, JSON.stringify({ ...choice, version: 1, accessMode: 'acceptAll' }));
    await mount();
    expect(input().value).toBe('');
    expect(container.textContent).not.toContain('Private note');
    expect(queueView()).toBeNull();
    expect(access()).toBe('ask');
    await button('Review recovery');
    expect(container.querySelector('.draft-recovery')?.textContent).toContain(alpha);
    await project(bravo);
    expect(container.textContent).not.toContain('Recover here');
    await button('Review recovery');
    await button('Cancel');
    expect(input().value).toBe('');
    await button('Review recovery');
    expect(container.querySelector('.draft-recovery')?.textContent).toContain(bravo);
    await button('Recover here');
    expect(input().value).toBe('Private note');
    expect(queueView()?.textContent).toContain(queue[0]!.text);
    expect(draftAt(loadWorkspaceDrafts(), bravo)?.queue).toEqual(queue);
    expect(access()).toBe('ask');
    expect(agent()).toBe('build');
    expect(loadWorkspaceDrafts().unassigned).toBeUndefined();
    await project(alpha);
    expect(input().value).toBe('');
    expect(queueView()).toBeNull();
    expect(bridge.restore).not.toHaveBeenCalled();
    expectNoSideEffects();
  });

  it('reopens a queued-only draft from the sidebar and locks submission during restoration', async () => {
    const active = session({ model_id: 'base' });
    displayed = pending(alpha, { session: active, sessions: [active] });
    saveWorkspaceDrafts({ entries: [{ workspace: alpha, queue, choice }] });
    let finish!: (result: WorkspaceSnapshot) => void;
    bridge.restore.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
    await mount();
    await click('[data-testid="sidebar-new-thread-draft-row"]');
    expect(calls('begin_new_thread')).toHaveLength(1);
    expect(queueView()?.textContent).toContain(queue[0]!.text);
    await type('Keep my text');
    await enter();
    await enter(true);
    expect(bridge.restore).toHaveBeenCalledTimes(1);
    expect(bridge.send).not.toHaveBeenCalled();
    await act(async () => finish(pending(alpha, { agent: 'coach', model_id: 'special' })));
    expect(input().value).toBe('Keep my text');
    expect(agent()).toBe('coach');
    expectNoSideEffects();
  });

  it('restores the unsent draft alongside an unrelated background turn', async () => {
    displayed = pending(alpha, { busy: true, running_session_id: SESSION_ID_2, running_session_ids: [SESSION_ID_2] });
    saveWorkspaceDrafts({ entries: [{ workspace: alpha, choice }] });
    await mount();
    expect(agent()).toBe('coach');
    expect(bridge.restore).toHaveBeenCalledTimes(1);
    expectNoSideEffects();
  });

  it('adopts only the confirmed project and leaves another waiting draft untouched', async () => {
    saveWorkspaceDrafts({ entries: [
      { workspace: alpha, text: 'Start', access: 'acceptEdits', choice },
      { workspace: bravo, text: 'Other project', queue },
    ] });
    await mount();
    await enter();
    expect(bridge.send).toHaveBeenCalledTimes(1);
    expect(loadAccessModes()).toEqual({ [SESSION_ID]: 'acceptEdits' });
    expect(draftAt(loadWorkspaceDrafts(), alpha)).toBeUndefined();
    expect(draftAt(loadWorkspaceDrafts(), bravo)).toEqual({ workspace: bravo, text: 'Other project', queue });
  });

  it('restores a rejected send to its project without changing the chosen primary', async () => {
    saveWorkspaceDrafts({ entries: [{ workspace: alpha, text: 'Retry this', choice }] });
    bridge.send.mockRejectedValueOnce(new Error('Try again'));
    await mount();
    await enter();
    expect(bridge.send).toHaveBeenCalledTimes(1);
    expect(input().value).toBe('Retry this');
    expect(agent()).toBe('coach');
    expect(draftAt(loadWorkspaceDrafts(), alpha)?.text).toBe('Retry this');
    expect(draftAt(loadWorkspaceDrafts(), alpha)?.choice).toEqual(choice);
  });

  it('binds an effort-only draft to the exact chosen model, including explicit Default', async () => {
    displayed = pending(alpha, { reasoning_effort: 'low' });
    await mount();
    await click('[aria-label="Reasoning variant"]');
    const options = Array.from(document.querySelectorAll<HTMLElement>('[role="option"]'));
    await act(async () => options.find((entry) => entry.textContent === 'Default')!.click());
    expect(draftAt(loadWorkspaceDrafts(), alpha)?.choice).toEqual({
      modelId: 'base', baselineModelId: 'base', agent: 'build', effectiveModelId: 'base', effort: 'default',
    });
    await project(bravo);
    expect(bridge.restore).not.toHaveBeenCalled();
    await project(alpha);
    expect(bridge.restore).toHaveBeenCalledWith({
      model_id: 'base', agent: 'build', effective_model_id: 'base', effort: 'default',
    });
    expectNoSideEffects();
  });

  it.each(['admitted', 'rejected'])('keeps a late %s command in its original queue after switching projects', async (outcome) => {
    const command = { id: 'before', text: 'Review the fixture', createdAt: 1,
      overrides: { agent: 'general', subtask: true, model: null } };
    const elsewhere = { ...queue[0]!, text: 'Only in Bravo' };
    saveWorkspaceDrafts({ entries: [
      { workspace: alpha, queue: [command, ...queue], access: 'acceptEdits' },
      { workspace: bravo, text: 'Other project', queue: [elsewhere], access: 'ask' },
    ] });
    let finish!: (result: { session_id: string; created_workspace: string }) => void;
    let reject!: (error: Error) => void;
    bridge.send.mockImplementation(() => new Promise((resolve, fail) => { finish = resolve; reject = fail; }));
    await mount();
    await click('[aria-label="Send next queued prompt"]');
    expect(bridge.send).toHaveBeenCalledTimes(1);
    await project(bravo);
    await act(async () => {
      if (outcome === 'admitted') finish({ session_id: SESSION_ID, created_workspace: alpha });
      else reject(new Error('Rejected'));
    });
    expect(input().value).toBe('Other project');
    expect(queueView()?.textContent).toContain('Only in Bravo');
    expect(access()).toBe('ask');
    expect(draftAt(loadWorkspaceDrafts(), bravo)?.queue).toEqual([elsewhere]);
    if (outcome === 'admitted') {
      expect(loadAccessModes()).toEqual({ [SESSION_ID]: 'acceptEdits' });
      expect(loadQueueStore()['session:' + SESSION_ID]).toEqual(queue);
      expect(draftAt(loadWorkspaceDrafts(), alpha)).toBeUndefined();
    } else {
      expect(draftAt(loadWorkspaceDrafts(), alpha)?.queue).toEqual([command, ...queue]);
      expect(draftAt(loadWorkspaceDrafts(), alpha)?.held).toBe(true);
      expect(loadAccessModes()).toEqual({});
    }
    expect(bridge.send).toHaveBeenCalledTimes(1);
  });
});
