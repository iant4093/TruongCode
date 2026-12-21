// @vitest-environment jsdom
import { beforeEach, describe, expect, it } from 'vitest';
import { ACCESS_MODE_STORAGE_KEY, loadAccessModes } from '../lib/accessMode';
import { DRAFTS_STORAGE_KEY, loadDrafts, MAX_DRAFT_ENTRIES, MAX_DRAFT_LENGTH } from '../lib/drafts';
import { FOLLOWUPS_STORAGE_KEY, loadQueueStore, MAX_QUEUE_ITEMS } from '../lib/followups';
import { NEW_THREAD_DRAFT_STORAGE_KEY } from '../lib/newThreadDraft';
import { draftSelection } from '../lib/modelSelection';
import {
  draftAt, loadWorkspaceDrafts, migrateWorkspaceDrafts, patchDraft, projectPending,
  saveWorkspaceDrafts, withoutPending, WORKSPACE_DRAFTS_KEY,
} from '../lib/workspaceDrafts';
import { stateFromSnapshot } from '../lib/workbench';
import { model, snapshot } from './fixtures';

const workspace = 'C:/Work/demo';
const choice = {
  agent: 'coach', modelId: 'base', baselineModelId: 'base',
  effectiveModelId: 'custom', effort: 'default' as const,
};
const item = { id: 'one', text: 'Review', createdAt: 1 };
beforeEach(() => localStorage.clear());

describe('project draft records', () => {
  it('keeps an explicitly chosen Persistent variant when restoring a project draft', () => {
    const record = patchDraft({ entries: [] }, workspace, {
      text: 'Verify', choice: { ...choice, effort: 'persistent' },
    });
    expect(saveWorkspaceDrafts(record)).toBe(true);
    expect(draftAt(loadWorkspaceDrafts(), workspace)?.choice?.effort).toBe('persistent');
  });

  it('retains exact canonical owners and projects only the requested pending bucket', () => {
    const first = patchDraft({ entries: [] }, workspace, { text: ' keep\n', access: 'acceptEdits', choice });
    const book = patchDraft(first, 'C:/work/demo', { queue: [item] });
    expect(saveWorkspaceDrafts(book)).toBe(true);
    const read = loadWorkspaceDrafts();
    expect(read).toEqual(book);
    expect(draftAt(read, 'C:/Work/demo/') ?? null).toBeNull();
    expect(draftAt(read, workspace)?.choice?.effort).toBe('default');
    const named = { named: 'keep' };
    const pending = projectPending(named, draftAt(read, workspace)?.text);
    expect(pending).toEqual({ ...named, new: ' keep\n' });
    expect(projectPending(pending, undefined)).toEqual(named);
    expect(withoutPending(pending)).toEqual(named);
    expect(named).toEqual({ named: 'keep' });
  });

  it('bounds entry count, text and queue, and refuses malformed or unbound preferences', () => {
    const entries = Array.from({ length: MAX_DRAFT_ENTRIES + 7 }, (_, i) => ({ workspace: '/p/' + i, text: 'draft' }));
    expect(saveWorkspaceDrafts({ entries })).toBe(true);
    expect(loadWorkspaceDrafts().entries).toHaveLength(MAX_DRAFT_ENTRIES);
    expect(draftAt(loadWorkspaceDrafts(), '/p/0')).toBeUndefined();
    const queue = Array.from({ length: MAX_QUEUE_ITEMS + 3 }, (_, i) => ({ ...item, id: String(i) }));
    localStorage.setItem(WORKSPACE_DRAFTS_KEY, JSON.stringify({ version: 1, entries: [
      { workspace: 'relative', text: 'blocked' }, { workspace: '/bad\u0000', text: 'blocked' },
      { workspace: '/oversize', text: 'x'.repeat(MAX_DRAFT_LENGTH + 1) },
      { workspace: '/unknown', choice: { ...choice, effort: 'impossible' } },
      { workspace: '/unbound', choice: { ...choice, effectiveModelId: undefined } },
      { workspace, access: 'always', queue: [item, item, ...queue] },
    ] }));
    const read = loadWorkspaceDrafts();
    expect(read.entries).toHaveLength(1);
    expect(read.entries[0]?.queue).toHaveLength(MAX_QUEUE_ITEMS);
    expect(read.entries[0]?.queue?.[1]?.id).toBe('0');
    expect(read.entries[0]?.access).toBeUndefined();
  });

  it('keeps legacy text and plain queue items unassigned while preserving named chat state', () => {
    localStorage.setItem(DRAFTS_STORAGE_KEY, JSON.stringify({ version: 1, drafts: { new: 'old', 'session:a': 'mine' } }));
    localStorage.setItem(FOLLOWUPS_STORAGE_KEY, JSON.stringify({
      version: 1, queues: { new: [{ ...item, overrides: { model: 'custom', subtask: true } }], 'session:a': [item] },
    }));
    localStorage.setItem(ACCESS_MODE_STORAGE_KEY, JSON.stringify({ new: 'acceptAll', a: 'ask' }));
    localStorage.setItem(NEW_THREAD_DRAFT_STORAGE_KEY, JSON.stringify({ ...choice, version: 1, accessMode: 'acceptAll' }));
    const initial = loadWorkspaceDrafts();
    expect(initial).toEqual({ entries: [], unassigned: { text: 'old', queue: [item] } });
    migrateWorkspaceDrafts(initial);
    expect(loadWorkspaceDrafts()).toEqual(initial);
    expect(loadDrafts()).toEqual({ 'session:a': 'mine' });
    expect(loadQueueStore()).toEqual({ 'session:a': [item] });
    expect(loadAccessModes()).toEqual({ a: 'ask' });
    expect(localStorage.getItem(NEW_THREAD_DRAFT_STORAGE_KEY)).toBeNull();
    const throwing = { getItem: () => null, setItem: () => { throw Error('full'); }, removeItem: () => {} };
    expect(saveWorkspaceDrafts(initial, throwing)).toBe(false);
    expect(() => migrateWorkspaceDrafts(initial, throwing)).not.toThrow();
  });

  it('only requests an actual selection for an eligible pending draft', () => {
    const draft = snapshot({
      workspace_path: workspace, session: null, model_id: 'base',
      models: [model({ id: 'base' }), model({ id: 'custom' })],
      agents: [{ name: 'coach', model: 'custom', scope: 'global', tools: 'all', mode: 'primary', description: 'Coach' }],
    });
    const board = stateFromSnapshot(draft);
    expect(draftSelection(board, { agent: 'build', modelId: 'base', baselineModelId: 'base' })).toBeNull();
    expect(draftSelection(board, { ...choice, agent: 'removed' })).toBeNull();
    expect(draftSelection(board, { ...choice, modelId: 'gone' })).toBeNull();
    expect(draftSelection(stateFromSnapshot(snapshot()), choice)).toBeNull();
    expect(draftSelection(board, choice)?.request).toEqual({
      kind: 'restore', selection: { agent: 'coach', model_id: 'base', effective_model_id: 'custom', effort: 'default' },
    });
  });
});
