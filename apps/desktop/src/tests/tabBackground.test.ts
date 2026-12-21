import { describe, expect, it } from 'vitest';
import { backgroundGesture, backgroundOwner, backgroundPlan, verifyBackground } from '../lib/tabBackground';
import { session } from './fixtures';

const workspace = 'C:/Development/Folder';
const result = { ...session(), workspace_path: workspace };
const owner = { id: result.id, created_at: result.created_at, workspace_path: workspace };
const tab = { id: 'tab:' + result.id, sessionId: result.id };
const scope = {
  board: { workspacePath: workspace, sessions: [result], activeSession: null },
  overview: null, pendingDelete: null, sessionUi: { hidden: [], archived: [] },
  preferences: { openTabs: [], snoozedTabs: [], interfaceLayout: 'side' },
};

describe('background tab eligibility', () => {
  it('uses only the platform modifier on primary press, plus middle on either platform', () => {
    const primary = { button: 0, shiftKey: false, altKey: false, metaKey: false, ctrlKey: false };
    for (const mac of [true, false]) {
      const exact = { ...primary, metaKey: mac, ctrlKey: !mac };
      expect(backgroundGesture(exact, mac)).toBe(true);
      expect(backgroundGesture(exact, !mac)).toBe(false);
      for (const extra of [{ altKey: true }, { shiftKey: true },
        { metaKey: true, ctrlKey: true }, { button: 2 }]) {
        expect(backgroundGesture({ ...exact, ...extra }, mac)).toBe(false);
      }
      expect(backgroundGesture(primary, mac)).toBe(false);
      expect(backgroundGesture({ ...primary, button: 1 }, mac)).toBe(true);
    }
  });

  it('excludes missing local rows, children, aliases, conflicts, hidden, deleted and archived rows', () => {
    for (const row of [{ ...result, parent_id: 'agent' }, { ...result, id: 'forged' },
      { ...result, workspace_path: 'C:/Development/folder' }, { ...result, created_at: 0 },
      { ...result, created_at: result.created_at + 1 }]) {
      expect(backgroundOwner(scope, row)).toBeUndefined();
    }
    for (const patch of [
      { board: { ...scope.board, sessions: [] } },
      { board: { ...scope.board, activeSession: { ...result, parent_id: 'worker' } } },
      { sessionUi: { hidden: [result.id], archived: [] } },
      { sessionUi: { archived: [result.id], hidden: [] } },
      { pendingDelete: { hiddenIds: [result.id] } },
    ]) expect(backgroundOwner({ ...scope, ...patch }, result)).toBeUndefined();
  });

  it('keeps the exact snoozed view, drops snippets, verifies a single matching primary owner', async () => {
    const row = { ...result, snippets: ['private prompt'] };
    const plan = backgroundPlan({ ...scope, preferences: { ...scope.preferences, snoozedTabs: [tab] } }, row);
    expect(plan).toEqual({ ...owner, parent_id: null, tabId: tab.id + '~2', title: result.title });
    if (typeof plan === 'string') throw new Error(plan);
    expect(await verifyBackground(plan, async (ids) => ids.length === 1 && ids[0] === row.id ? [owner] : [])).toBe(true);
    for (const reply of [null, [], [owner, owner], [{ ...owner, parent_id: null }], [{ ...owner, id: 'other' }],
      [{ ...owner, created_at: owner.created_at + 1 }], [{ ...owner, workspace_path: '/elsewhere' }]]) {
      expect(await verifyBackground(plan, async () => reply)).toBe(false);
    }
    expect(await verifyBackground(plan, async () => { throw new Error('private'); })).toBe(false);
  });
});
