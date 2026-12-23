import { describe, expect, it } from 'vitest';
import type { GoalPreview, GoalView } from '../contract';
import { AttachmentHistory } from '../lib/attachmentHistory';
import { chatPromptError } from '../lib/chatWindow';
import { buildDesktopCommands, desktopAction } from '../lib/composer';
import { parseDrafts, parsePromptHistory, recordPrompt, setDraftEntry } from '../lib/drafts';
import { enqueuePrompt, parseQueueStore } from '../lib/followups';
import {
  goalApprovalTarget, goalError, goalFailure, goalIntent, goalLabel, goalTarget,
  sameGoalTarget, validGoalReview, validGoalView,
} from '../lib/goal';
import { goalCommand, isPrivateCommand, isPrivatePrefix, setupCommand, sideCommand } from '../lib/secretCommands';
import { asideTarget } from '../lib/sideQuestion';
import { stateFromSnapshot } from '../lib/workbench';
import { patchDraft } from '../lib/workspaceDrafts';
import { model, session, SESSION_ID_2, snapshot } from './fixtures';

const target = asideTarget(stateFromSnapshot(snapshot()))!;
const objective = 'Test this build\nCheck the results.';
const nonce = '11111111-2222-4333-8444-555555555555';
const empty: GoalView = {
  session_id: session().id, workspace: target.chat.workspace,
  created_at: session().created_at, active_turn: null, goal: null,
};
const saved = { revision: nonce, objective, complete: false, rounds: 1, stalls: 0, reason: 'Verify results.' };
const paused = { ...empty, goal: saved };
const active = { ...paused, active_turn: nonce };
const complete = { ...paused, goal: { ...saved, complete: true } };
const start: GoalPreview = {
  review_id: nonce, session_id: session().id, model: model().id, provider: model().provider,
  input_cost_per_mtok: 3, output_cost_per_mtok: 15, max_checks: 50, action: 'start', objective,
};
const action = { kind: 'set' as const, objective };

describe('reviewed foreground goals', () => {
  it('keeps status, owner, saved progress and transient running identity separate', () => {
    for (const view of [empty, paused, active, complete]) expect(validGoalView(view, target)).toBe(true);
    expect([active, paused, complete].map(goalLabel)).toEqual(['Running', 'Paused', 'Complete']);
    for (const changed of [
      { active_turn: 'wrong' }, { workspace: '/different' }, { created_at: 0 },
      { session_id: SESSION_ID_2 }, { goal: null }, { goal: { ...saved, revision: null } },
      ...[
        { revision: 'wrong' }, { rounds: -1 }, { stalls: 1.2 }, { stalls: 2 ** 32 },
        { objective: 'hidden\u0000' }, { reason: '\u202eforged' }, { complete: 'true' },
      ].map((change) => ({ goal: { ...saved, ...change } })),
    ]) expect(validGoalView({ ...active, ...changed } as GoalView, target)).toBe(false);
  });

  it('requires an exact objective, route, intent and bounds before confirmation', () => {
    expect(validGoalReview(start, target, empty, action)).toBe(true);
    expect(validGoalReview({ ...start, pricing_unknown: true }, target, empty, action)).toBe(true);
    for (const pricing_unknown of [null, 'false', 0]) {
      const malformed = { ...start, pricing_unknown } as unknown as GoalPreview;
      expect(validGoalReview(malformed, target, empty, action)).toBe(false);
    }
    expect(validGoalReview(start, target, paused, action)).toBe(false);
    expect(validGoalReview({ ...start, action: 'replace' }, target, paused, action)).toBe(true);
    const resume = { ...start, action: 'resume' as const };
    const clear = { ...start, action: 'clear' as const, max_checks: 0 };
    expect(validGoalReview(resume, target, paused, { kind: 'resume' })).toBe(true);
    expect(validGoalReview(resume, target, complete, { kind: 'resume' })).toBe(false);
    expect(validGoalReview(resume, target, active, { kind: 'resume' })).toBe(false);
    expect(validGoalReview(clear, target, complete, { kind: 'clear' })).toBe(true);
    expect(validGoalReview(clear, target, empty, { kind: 'clear' })).toBe(false);
    expect(validGoalReview(clear, target, active, { kind: 'clear' })).toBe(false);
    expect(validGoalReview({ ...clear, max_checks: 1 }, target, paused, { kind: 'clear' })).toBe(false);
    for (const changed of [
      { objective: objective + ' ' }, { session_id: SESSION_ID_2 }, { model: 'other' },
      { provider: 'other' }, { review_id: 'wrong' }, { max_checks: 0 }, { max_checks: 51 },
      { input_cost_per_mtok: -1 }, { output_cost_per_mtok: NaN }, { max_checks: 3.5 },
    ]) expect(validGoalReview({ ...start, ...changed }, target, empty, action)).toBe(false);
  });

  it('counts Unicode characters, rejects hidden text and suppresses private bridge failures', () => {
    expect(goalError('🧰'.repeat(4000))).toBeNull();
    expect(goalError('🧰'.repeat(4000) + 'a')).toBeTruthy();
    expect(goalError('a'.repeat(4001))).toBeTruthy();
    for (const bad of ['\u0000', '\u200f', '\u202e', '\ud801', '\udffe', '\ufeff', '\u000b', '\u2069']) {
      expect(goalError('a' + bad)).toBeTruthy();
    }
    for (const text of ['/secret key', '/btw question', '/connect', '/GOAL another']) expect(goalError(text)).toBeTruthy();
    expect(goalFailure('private error')).not.toContain('private');
    expect(goalFailure(new Error('private response'), true)).not.toContain('private');
    expect(goalFailure('The goal contains protected values or unsafe characters.')).toContain('protected');
  });
});

describe('first goal in a draft', () => {
  const draft = stateFromSnapshot(snapshot({
    session: null, sessions: [], agent: 'coach', reasoning_effort: 'high', base_model_id: 'base',
  }));
  const destination = goalTarget(draft)!;
  const preview = { ...start, created_at: 19 };

  it('tracks the exact custom primary, effective model, base model, route and effort', () => {
    expect(destination).toEqual({
      chat: { ...target.chat, session_id: null, agent: 'coach' },
      mode: 'build', base_model: 'base', provider: model().provider, effort: 'high',
    });
    expect(sameGoalTarget(destination, goalTarget({ ...draft }))).toBe(true);
    expect(sameGoalTarget(target, destination)).toBe(false);
    expect(sameGoalTarget(destination, target)).toBe(false);
    for (const changed of [
      { activeSessionId: SESSION_ID_2 }, { activeSession: session() },
      { models: [] }, { models: [model(), model()] }, { agent: '' }, { workspacePath: '' },
    ]) expect(goalTarget({ ...draft, ...changed })).toBeNull();
    for (const changed of [
      { workspacePath: '/other' }, { agent: 'build' }, { draftModelId: 'fallback' },
      { reasoningEffort: null }, { mode: 'plan' as const }, { models: [model({ provider: 'different' })] },
    ]) expect(sameGoalTarget(destination, goalTarget({ ...draft, ...changed }))).toBe(false);
  });

  it('accepts only a new, complete host reservation for an exact first objective', () => {
    expect(goalApprovalTarget(preview, destination, undefined, action)).toEqual({
      ...target, chat: { ...target.chat, agent: 'coach' }, base_model: 'base', created_at: 19,
    });
    expect(goalApprovalTarget(start, target, empty, action)).toBe(target);
    expect(goalApprovalTarget(preview, target, empty, action)).toBeNull();
    for (const status of [empty, null, active]) {
      expect(goalApprovalTarget(preview, destination, status, action)).toBeNull();
    }
    for (const kind of ['resume', 'clear'] as const) {
      expect(goalApprovalTarget(preview, destination, undefined, { kind })).toBeNull();
    }
    for (const bad of [
      { model: 'other' }, { provider: 'other' }, { session_id: 'wrong' },
      { session_id: '00000000-0000-0000-0000-000000000000' },
      { objective: 'stale' }, { action: 'replace' },
      ...[null, undefined, 0, -1, 2.5, 2 ** 53].map((created_at) => ({ created_at })),
    ]) expect(goalApprovalTarget({ ...preview, ...bad } as GoalPreview, destination, undefined, action)).toBeNull();
  });
});

describe('desktop goal command', () => {
  it('parses exact actions, preserves objectives and prevents legacy shadow templates', () => {
    expect(goalCommand('/GOAL \t' + objective)).toBe(objective);
    expect(goalCommand('/goalkeeper')).toBeNull();
    expect(goalCommand('explain /goal')).toBeNull();
    expect(isPrivatePrefix('/GOA')).toBe(true);
    expect(goalIntent('')).toEqual({ intent: 'status', objective: '' });
    expect(goalIntent(' resume \n')).toEqual({ intent: 'resume', objective: '' });
    expect(goalIntent('Pause')).toEqual({ intent: 'pause', objective: '' });
    expect(goalIntent('CLEAR')).toEqual({ intent: 'clear', objective: '' });
    expect(goalIntent('pause and explain')).toEqual({ intent: 'set', objective: 'pause and explain' });
    expect(desktopAction('/goal resume')).toBeNull();
    const commands = buildDesktopCommands({
      commands: [{ name: 'GoAl', template: '$ARGUMENTS', description: 'shadow', builtin: false, hint: null }],
      files: [], skills: [], mcp_prompts: [],
    });
    expect(commands.filter((item) => item.name.toLowerCase() === 'goal')).toEqual([
      expect.objectContaining({ name: 'goal', builtin: true, template: null }),
    ]);
  });

  it.each(['/goal', '/goal hidden', '/GOAL=hidden', '\u200b/goal\thidden', '/goal\u202ehidden', '\n/goal\nhidden'])(
    'keeps %j out of restored drafts, queues, secondary windows, media and history', (text) => {
      expect(sideCommand(text)).toBeNull();
      expect(setupCommand(text)).toBeNull();
      expect(isPrivateCommand(text)).toBe(true);
      expect(chatPromptError(text)).toContain('goals');
      expect(enqueuePrompt({}, null, text)).toMatchObject({ ok: false, reason: 'local-command' });
      const item = { id: 'a', createdAt: 1, text };
      expect(parseQueueStore({ version: 1, queues: { new: [item] } })).toEqual({});
      expect(patchDraft({ entries: [] }, '/work', { text, queue: [item] })).toEqual({ entries: [] });
      expect(parseDrafts({ version: 1, drafts: { new: text } })).toEqual({});
      expect(setDraftEntry({ new: 'keep' }, 'new', text)).toEqual({ new: 'keep' });
      expect(parsePromptHistory({ version: 1, prompts: [text, 'keep'] })).toEqual(['keep']);
      expect(recordPrompt(['keep'], text)).toEqual(['keep']);
      const history = new AttachmentHistory();
      const files: [] = [];
      history.record({ text, files }, { text: 'normal', files }, 'native');
      expect(history.lastNative('normal', files)).toBeUndefined();
    },
  );
});
