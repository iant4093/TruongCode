import { expect, it } from 'vitest';
import { buildDesktopCommands } from '../lib/composer';
import { fastTarget, sameFastTarget } from '../lib/fast';
import { stateFromSnapshot } from '../lib/workbench';
import { SESSION_ID, SESSION_ID_2, model, session, snapshot } from './fixtures';

const primary = session({ model_id: 'test' });
const supported = model({ id: 'test', provider: 'openai', supports_fast: true });
const current = stateFromSnapshot(snapshot({
  session: primary, sessions: [primary], model_id: supported.id, models: [supported],
}));

it('requires an explicit, unambiguous host capability and a complete root or draft', () => {
  const target = fastTarget(current)!;
  expect(target).toEqual({
    sessionId: SESSION_ID, workspace: '/work/demo', provider: 'openai',
    mode: 'build', agent: 'build', modelId: supported.id,
  });
  expect(fastTarget({ ...current, activeSession: null, activeSessionId: null }))
    .toEqual({ ...target, sessionId: null });
  expect(fastTarget({ ...current, activeSession: null })).toBeNull();
  expect(fastTarget({ ...current, activeSessionId: null })).toBeNull();
  expect(fastTarget({ ...current, activeSession: { ...primary, parent_id: SESSION_ID_2 } })).toBeNull();
  expect(fastTarget({ ...current, mode: 'plan' })).toBeNull();
  expect(fastTarget({ ...current, workspacePath: '' })).toBeNull();
  expect(fastTarget({ ...current, agent: '' })).toBeNull();
  for (const models of [
    [], [{ ...supported, supports_fast: false }], [{ ...supported, supports_fast: undefined }],
    [{ ...supported, provider: '' }], [supported, { ...supported, provider: 'other' }],
    [{ ...supported, id: 'other-model' }],
  ]) expect(fastTarget({ ...current, models })).toBeNull();
});

it('binds consent to every field the host checks, including the effective agent and provider', () => {
  const target = fastTarget(current)!;
  expect(sameFastTarget(target, { ...target })).toBe(true);
  expect(sameFastTarget(target, null)).toBe(false);
  expect(sameFastTarget(target, { ...target, sessionId: null })).toBe(false);
  for (const change of [
    { sessionId: SESSION_ID_2 }, { workspace: '/other' }, { provider: 'other' },
    { modelId: 'other' }, { agent: 'planner' }, { mode: 'plan' as const },
  ]) expect(sameFastTarget(target, { ...target, ...change })).toBe(false);
});

it('retains worker ownership when either snapshot record lags the other', () => {
  const child = { ...primary, parent_id: SESSION_ID_2 };
  for (const [displayed, listed] of [[primary, child], [child, primary]]) {
    const board = stateFromSnapshot(snapshot({
      session: displayed, sessions: [listed], model_id: supported.id, models: [supported],
    }));
    expect(board.activeSession?.parent_id).toBe(SESSION_ID_2);
    expect(board.sessions[0].parent_id).toBe(SESSION_ID_2);
    expect(fastTarget(board)).toBeNull();
  }
});

it('reserves neither speed alias until commands load and retains custom commands of either name', () => {
  const menu = { commands: [], files: [], skills: [], mcp_prompts: [] };
  const custom = {
    name: 'fast', description: 'Existing custom command', template: 'Check $ARGUMENTS', hint: null, builtin: false,
  };
  const speeds = (commands: ReturnType<typeof buildDesktopCommands>) =>
    commands.filter((command) => ['fast', 'speed'].includes(command.name.toLowerCase()));
  expect(speeds(buildDesktopCommands(null, true))).toEqual([]);
  expect(speeds(buildDesktopCommands(menu))).toEqual([]);
  expect(speeds(buildDesktopCommands(menu, true)).map((item) => item.name)).toEqual(['fast', 'speed']);
  const overrides = [custom, { ...custom, name: 'Speed' }];
  expect(speeds(buildDesktopCommands({ ...menu, commands: overrides }, true))).toEqual(overrides);
});
