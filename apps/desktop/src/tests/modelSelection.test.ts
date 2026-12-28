import { beforeEach, describe, expect, it, vi } from 'vitest';
import { setAgent, setModel } from '../contract';
import { effortOwner } from '../lib/effortSelection';
import {
  applySelection, baseModel, ownsSelection, sameSelectionOwner, type ModelSelection,
} from '../lib/modelSelection';
import { stateFromSnapshot } from '../lib/workbench';
import { CHILD_SESSION_ID, model, session, SESSION_ID_2, snapshot, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
const parent = session();
const child = session({ id: CHILD_SESSION_ID, parent_id: parent.id });
const other = session({ id: SESSION_ID_2 });
const custom = snapshot({
  agent: 'coach', model_id: 'override', base_model_id: parent.model_id,
  agents: [{ name: 'coach', description: 'Coach', scope: 'global', mode: 'primary', model: 'override', tools: 'all' }],
  models: [model(), model({ id: 'override' }), model({ id: 'another' })],
  session: parent, sessions: [parent, child, other],
  messages: [userMessage('question', 'Live turn')],
  running_session_ids: [other.id], running_session_id: other.id,
});
const board = stateFromSnapshot(custom);
const { target, mode } = effortOwner(board);
const choice: ModelSelection = {
  request: { kind: 'model', model: 'override' }, target, mode, baseModel: baseModel(board), restoring: false,
};
const changed = { ...custom, agent: 'build', base_model_id: 'override', session: { ...parent, model_id: 'override' } };

beforeEach(() => { invoke.mockReset().mockResolvedValue(custom); });

describe('model and primary selection', () => {
  it('sends guarded targets for both commands and preserves the legacy IPC shapes', async () => {
    const preset = { workspace: target.workspace, session_id: parent.id, provider: 'anthropic', effort: 'low' as const };
    const draft = { ...target, session_id: null };
    await setAgent('build');
    await setAgent('build', draft);
    await setModel('other');
    await setModel('other', preset);
    await setModel('other', undefined, draft);
    await setModel('other', preset, target);
    expect(invoke.mock.calls).toEqual([
      ['set_agent', { agentId: 'build' }],
      ['set_agent', { agentId: 'build', target: draft }],
      ['set_model', { modelId: 'other' }],
      ['set_model', { modelId: 'other', preset }],
      ['set_model', { modelId: 'other', target: draft }],
      ['set_model', { modelId: 'other', preset, target }],
    ]);
  });

  it('resets a custom primary on a deliberate same-model pick without reviving stale rows', () => {
    const latest = { ...parent, title: 'Just renamed' };
    const live = { ...board, activeSession: latest, sessions: [latest] };
    const next = applySelection(live, choice, { ...changed, messages: [] });
    expect(next.agent).toBe('build');
    expect(next.modelId).toBe('override');
    expect(next.activeSession).toEqual({ ...latest, model_id: 'override' });
    expect(next.sessions).toEqual([next.activeSession]);
    expect(next.runningSessionIds).toBe(live.runningSessionIds);
    expect(next.turns).toBe(live.turns);
    expect(sameSelectionOwner(live, next)).toBe(false);
    expect(ownsSelection(next, { ...choice, target: effortOwner(next).target, baseModel: 'override' })).toBe(false);
  });

  it('ignores mismatched selections, active commands and substitutions even when another chat is busy', () => {
    expect(ownsSelection(board, choice)).toBe(true);
    for (const patch of [
      { modelId: 'another' }, { agent: 'build' }, { activeSessionId: other.id },
      { activeSession: null }, { workspacePath: '/other' }, { models: [] }, { cancelling: true },
      { runningSessionIds: [child.id] }, { runningSessionId: parent.id },
    ]) {
      const live = { ...board, ...patch };
      expect(applySelection(live, choice, changed)).toBe(live);
    }
    for (const patch of [
      { model_id: 'another' }, { agent: 'coach' }, { session: parent }, { session: other },
      { session: null }, { workspace_path: '/other' }, { base_model_id: parent.model_id },
      { busy: true }, { running_session_ids: [child.id] },
    ]) expect(applySelection(board, choice, { ...changed, ...patch })).toBe(board);
  });

  it('locks model, agent and effort changes across multiple worker levels on send and reply', () => {
    const nested = session({ id: 'nested', parent_id: child.id });
    const sessions = [nested, other, child]; // primary is only in activeSession
    const active = { ...board, sessions };
    expect(ownsSelection(active, choice)).toBe(true);
    expect(ownsSelection({ ...active, runningSessionIds: [other.id, nested.id] }, choice)).toBe(false);
    expect(ownsSelection({ ...active, runningSessionId: nested.id }, choice)).toBe(false);
    expect(applySelection(active, choice, { ...changed, sessions, running_session_ids: [nested.id] })).toBe(active);
    const unrelated = [nested, { ...child, parent_id: nested.id }, other];
    expect(ownsSelection({ ...active, sessions: unrelated, runningSessionIds: [nested.id] }, choice)).toBe(true);
  });

  it('requires a unique supported model and effort before and after a one-time picker change', () => {
    const preset = { modelId: 'override', provider: 'anthropic', effort: 'high' as const };
    const pending: ModelSelection = { ...choice,
      request: { kind: 'model', model: preset.modelId, provider: preset.provider, preset } };
    const high = { ...changed, reasoning_effort: preset.effort };
    const selected = changed.models[1];
    const variants = selected.reasoning_variants;
    expect(ownsSelection(board, pending)).toBe(true);
    expect(applySelection(board, pending, high).reasoningEffort).toBe('high');
    expect(applySelection(board, pending, changed)).toBe(board);
    for (const models of [
      [selected, { ...selected, provider: 'other' }], [selected, selected],
      [{ ...selected, reasoning_variants: variants.filter((entry) => entry.id !== 'high') }],
      [{ ...selected, reasoning_variants: [variants[0], variants[0], ...variants] }],
      [{ ...selected, reasoning_variants: variants.slice(1) }],
      [{ ...selected, reasoning_variants: [variants[0], { id: 'high' as const, label: 'Low' }] }],
    ]) {
      expect(ownsSelection({ ...board, models }, pending)).toBe(false);
      expect(applySelection(board, pending, { ...high, models })).toBe(board);
    }
    expect(applySelection(board, pending, { ...high, reasoning_variants: variants.slice(0, 2) })).toBe(board);
    expect(ownsSelection(board, { ...pending, request: { kind: 'model', model: 'override', preset,
      provider: 'other' } })).toBe(false);
  });

  it('checks the result of a preset and the effective model of an automatic or overridden agent', () => {
    const preset: ModelSelection = {
      ...choice, request: { kind: 'model', model: 'override',
        preset: { slot: 3, effort: 'high', provider: 'anthropic', modelId: 'override' } },
    };
    expect(applySelection(board, preset, changed)).toBe(board);
    const high = { ...changed, reasoning_effort: 'high' as const };
    expect(applySelection(board, preset, { ...high, models: [] })).toBe(board);
    expect(applySelection(board, preset, high).reasoningEffort).toBe('high');
    const live = { ...board, agent: 'build', modelId: parent.model_id };
    const agent: ModelSelection = {
      ...choice, target: effortOwner(live).target, request: { kind: 'agent', agent: 'coach' },
    };
    expect(applySelection(live, agent, custom).modelId).toBe('override');
    expect(applySelection(live, agent, { ...custom, agents: undefined })).toMatchObject({
      modelId: 'override', agent: 'coach', agents: [],
    });
    expect(applySelection(live, agent, { ...custom, model_id: parent.model_id }).agent).toBe('coach');
    expect(applySelection(live, agent, { ...custom, model_id: 'another' })).toBe(live);
  });
});

it('binds a picker selection to its displayed provider across catalog changes and a delayed reply', () => {
  const pending: ModelSelection = {
    ...choice, request: { kind: 'model', model: 'override', provider: 'anthropic' },
  };
  const replacement = model({ id: 'override', provider: 'replacement' });
  expect(ownsSelection(board, pending)).toBe(true);
  expect(ownsSelection({ ...board, models: [replacement] }, pending)).toBe(false);
  expect(applySelection(board, pending, { ...changed, models: [replacement] })).toBe(board);
  expect(applySelection(board, pending, { ...changed, models: [] })).toBe(board);
  expect(applySelection(board, pending, changed).agent).toBe('build');
});
