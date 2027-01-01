import { beforeEach, describe, expect, it, vi } from 'vitest';
import { setAgent, setModel } from '../contract';
import { effortOwner } from '../lib/effortSelection';
import {
  applySelection, baseModel, fallbackSelection, hasModelFallback, ownsSelection, sameSelectionOwner, type ModelSelection,
} from '../lib/modelSelection';
import { stateFromSessionDetail, stateFromSnapshot } from '../lib/workbench';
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
  sessionCreatedAt: parent.created_at,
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

  it('binds the switch to the original session even if the same ID is reused', () => {
    const reused = { ...parent, created_at: parent.created_at + 1 };
    const live = { ...board, activeSession: reused };
    const stale = { ...changed, session: { ...reused, model_id: 'override' } };
    expect(sameSelectionOwner(board, live)).toBe(false);
    expect(ownsSelection(live, choice)).toBe(false);
    expect(applySelection(board, choice, stale)).toBe(board);
    expect(applySelection(live, choice, stale)).toBe(live);
    expect(ownsSelection(board, { ...choice, sessionCreatedAt: null })).toBe(false);
    const mixed = { ...board, sessions: [reused, other] };
    expect(applySelection(mixed, choice, changed).sessions[0]).toBe(reused);
  });

  it('checks the unique route on both sides of ordinary choices and saved presets', () => {
    const selected = changed.models[1];
    const provider = selected.provider;
    const substitute = { ...selected, provider: 'replacement' };
    const preset = { slot: 2 as const, modelId: selected.id, provider, effort: null };
    for (const pending of [choice, { ...choice, request: { ...choice.request, provider } },
      { ...choice, request: { kind: 'model' as const, model: selected.id, preset } }]) {
      for (const models of [[selected, selected], [selected, substitute], [substitute, selected]]) {
        expect(ownsSelection({ ...board, models }, pending)).toBe(false);
        expect(applySelection(board, pending, { ...changed, models })).toBe(board);
      }
      expect(applySelection(board, pending, { ...changed, models: [substitute] })).toBe(board);
      const refreshed = { ...selected, context_window: 8192 };
      expect(applySelection(board, pending, { ...changed, models: [refreshed] }).models).toEqual([refreshed]);
    }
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

describe('resuming a chat with an unavailable saved model', () => {
  const saved = session({ model_id: 'gateway/removed-model' });
  const displayed = model();
  const source = snapshot({
    agent: 'build', model_id: displayed.id, base_model_id: displayed.id,
    session: saved, sessions: [saved, other], models: [displayed],
  });
  const live = stateFromSnapshot(source);
  const detail = {
    session: saved, model_id: displayed.id, mode: saved.mode, agent: 'build', messages: [],
    busy: false, running_session_id: null, reasoning_effort: null, reasoning_variants: [],
  };

  it('requires a known base model on snapshots and an explicit Build choice on session details', () => {
    expect(hasModelFallback(live)).toBe(true);
    expect(hasModelFallback(stateFromSessionDetail(live, detail))).toBe(true);
    for (const agent of [undefined, 'coach']) {
      expect(hasModelFallback(stateFromSessionDetail(live, { ...detail, agent }))).toBe(false);
    }
    for (const patch of [
      { agent: undefined }, { agent: 'coach' }, { base_model_id: undefined }, { base_model_id: 'another' },
      { session: null }, { session: { ...saved, parent_id: other.id } }, { session: { ...saved, created_at: 0 } },
      { session: { ...saved, model_id: ' ' } }, { session: { ...saved, model_id: displayed.id } },
      { sessions: [saved, saved] }, { sessions: [{ ...saved, created_at: saved.created_at - 1 }] },
      { models: [] }, { models: [displayed, model({ id: saved.model_id })] }, { models: [displayed, displayed] },
      { models: [displayed, { ...displayed, provider: 'duplicate' }] }, { models: [{ ...displayed, provider: '' }] },
      { busy: true }, { running_session_ids: [saved.id] },
    ]) expect(hasModelFallback(stateFromSnapshot({ ...source, ...patch }))).toBe(false);
  });

  it('requires a fresh explicit receipt to save a displayed fallback', () => {
    const request = { kind: 'model' as const, model: displayed.id, provider: displayed.provider };
    const fallback = fallbackSelection(live, request);
    const proof = { created_at: saved.created_at, saved_model: saved.model_id, provider: displayed.provider };
    expect(fallback).toEqual(proof);
    const pending: ModelSelection = {
      request, fallback, target: effortOwner(live).target, mode: live.mode,
      baseModel: saved.model_id, sessionCreatedAt: saved.created_at, restoring: false,
    };
    expect(ownsSelection(live, pending)).toBe(true);
    const preset = { provider: displayed.provider, modelId: displayed.id, effort: null };
    for (const stale of [
      { fallback: undefined }, { restoring: true }, { fallback: { ...proof, saved_model: 'elsewhere' } },
      { fallback: { ...proof, provider: 'other' } }, { fallback: { ...proof, created_at: saved.created_at + 1 } },
      { request: { ...request, model: saved.model_id } }, { request: { ...request, preset } },
      { request: { ...request, provider: undefined } }, { request: { kind: 'agent' as const, agent: 'build' } },
    ]) expect(ownsSelection(live, { ...pending, ...stale })).toBe(false);
    const reply = snapshot({ base_model_id: displayed.id });
    for (const stale of [
      { session: saved }, { sessions: [saved] }, { sessions: [parent, parent] }, { agent: undefined },
      { session: { ...parent, created_at: saved.created_at + 1 } }, { base_model_id: undefined },
      { models: [{ ...displayed, provider: 'other' }] },
    ]) expect(applySelection(live, pending, { ...reply, ...stale })).toBe(live);
    for (const stale of [
      { modelFallback: undefined }, { models: [displayed, model({ id: saved.model_id })] },
      { activeSession: { ...saved, created_at: saved.created_at + 1 } }, { streamingTurnId: 'sent' },
    ]) expect(ownsSelection({ ...live, ...stale }, pending)).toBe(false);
    const confirmed = applySelection(live, pending, reply);
    expect(confirmed.activeSession?.model_id).toBe(displayed.id);
    expect(confirmed.sessions.map((row) => row.model_id)).toEqual([displayed.id, other.model_id]);
    expect(hasModelFallback(confirmed)).toBe(false);
    expect(fallbackSelection(confirmed, request)).toBeUndefined();
  });

  it('drops the notice when the displayed chat, catalog, agent or turn changes', () => {
    for (const patch of [
      { activeSession: { ...saved, created_at: 42 } }, { activeSessionId: other.id }, { workspacePath: '/elsewhere' },
      { modelId: 'another' }, { agent: 'coach' }, { activeSession: { ...saved, model_id: 'other' } },
      { models: [displayed, displayed] }, { models: [displayed, model({ id: saved.model_id })] },
      { models: [{ ...displayed, provider: 'another' }] }, { busy: true }, { cancelling: true },
      { runningSessionIds: [child.id], sessions: [saved, child] }, { streamingTurnId: 'started' },
    ]) expect(hasModelFallback({ ...live, ...patch })).toBe(false);
    expect(hasModelFallback({ ...live, runningSessionIds: [other.id] })).toBe(true);
    expect(hasModelFallback({ ...live, activeSession: { ...saved, title: 'Same chat renamed' } })).toBe(true);
  });
});

describe('rendered picker receipts', () => {
  const picker = { owner: 'a'.repeat(64), catalog: 'b'.repeat(64) };
  const selected = { ...picker, owner: 'c'.repeat(64) };
  const receipt = { ...choice, picker };
  const guarded = stateFromSnapshot({ ...custom, picker });
  const confirmed = { ...changed, picker: selected, sessions: [changed.session, other] };

  it('sends the sibling receipt without changing the target, fallback or preset shapes', async () => {
    const preset = { workspace: target.workspace, session_id: parent.id, provider: 'anthropic', effort: 'low' as const };
    const fallback = { saved_model: 'old', provider: 'anthropic', created_at: 2 };
    await setAgent('build', target, picker);
    await setModel('other', preset, target, undefined, picker);
    await setModel('other', undefined, target, fallback, picker);
    expect(invoke.mock.calls).toEqual([
      ['set_agent', { agentId: 'build', target, picker }],
      ['set_model', { modelId: 'other', preset, target, picker }],
      ['set_model', { modelId: 'other', fallback, target, picker }],
    ]);
  });

  it('compares the owner and route declarations by value across metadata refreshes', () => {
    const restored = stateFromSnapshot({
      ...custom, models: custom.models.map((row) => ({ ...row, input_cost_per_mtok: 7 })), picker: { ...picker },
    }, guarded);
    expect(sameSelectionOwner(guarded, restored)).toBe(true);
    expect(ownsSelection(restored, receipt)).toBe(true);
    expect(ownsSelection(restored, choice)).toBe(false);
    for (const newer of [selected, { ...picker, catalog: 'd'.repeat(64) }, null, undefined]) {
      const moved = stateFromSnapshot({ ...custom, picker: newer }, guarded);
      expect(sameSelectionOwner(guarded, moved)).toBe(false);
      expect(ownsSelection(moved, receipt)).toBe(false);
      expect(applySelection(moved, receipt, confirmed)).toBe(moved);
    }
    expect(applySelection(restored, receipt, confirmed).picker).toEqual(selected);
  });

  it('refuses a stale reply, conflicting metadata or a missing owner after a guarded action', () => {
    for (const bad of [undefined, null, picker, { ...selected, catalog: 'd'.repeat(64) },
      { ...selected, owner: 'a'.repeat(63) }, { ...selected, owner: 'A'.repeat(64) }]) {
      expect(applySelection(guarded, receipt, { ...confirmed, picker: bad })).toBe(guarded);
    }
    expect(applySelection(guarded, receipt, { ...confirmed, sessions: [parent] })).toBe(guarded);
    expect(applySelection(guarded, receipt, confirmed).modelId).toBe('override');
  });
});
