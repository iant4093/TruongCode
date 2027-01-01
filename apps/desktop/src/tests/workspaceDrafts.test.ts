// @vitest-environment jsdom
import { beforeEach, describe, expect, it } from 'vitest';
import { ACCESS_MODE_STORAGE_KEY, loadAccessModes } from '../lib/accessMode';
import { DRAFTS_STORAGE_KEY, loadDrafts, MAX_DRAFT_ENTRIES, MAX_DRAFT_LENGTH } from '../lib/drafts';
import { FOLLOWUPS_STORAGE_KEY, loadQueueStore, MAX_QUEUE_ITEMS } from '../lib/followups';
import { NEW_THREAD_DRAFT_STORAGE_KEY } from '../lib/newThreadDraft';
import { draftSelection } from '../lib/modelSelection';
import {
  draftAt, draftDelivery, loadWorkspaceDrafts, migrateWorkspaceDrafts, parkedDraftFolders, patchDraft, projectPending, replaceWorkspaceDrafts,
  saveWorkspaceDrafts, withoutPending, WORKSPACE_DRAFTS_KEY, WorkspaceDraftQueues,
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

describe('unlisted draft folders', () => {
  it('offers only safe local text or queue owners in last-used order, without reading queue rows', () => {
    const queue = [item];
    Object.defineProperty(queue, '0', { get: () => { throw Error('Queue content inspected'); } });
    const book = {
      entries: [
        { workspace: '/team/first', text: 'Keep this private' },
        { workspace: '/team/second', queue },
        { workspace: '/team/current', text: 'Already here' },
        { workspace: '/team/listed', text: 'Already listed' },
        { workspace: '/team/blank', text: '  ' },
        { workspace: '/team/agent', choice },
        { workspace: '/team/access', access: 'ask' as const },
      ],
      unassigned: { text: 'Unassigned' },
    };
    expect(parkedDraftFolders(book, '/team/current', [{ path: '/team/listed' }], false)).toEqual([
      { workspace: '/team/second', label: 'second' },
      { workspace: '/team/first', label: 'first' },
    ]);
    expect(parkedDraftFolders(book, '', [], false)).toEqual([]);
  });

  it('uses one parent to distinguish equal names and omits unresolved or misleading locations', () => {
    const entries = [
      '/a/one/notes', '/b/two/Notes', '/a/one/tool', '/b/one/tool',
      '/', '//host/share', '/tmp/', '/a/../bad', '/a/./bad', '/a/ hidden', '/private/ab\\cd',
      '/hidden/\u202ename', '/bad\u2060/path', '/a/' + 'x'.repeat(65), 'C:/another/platform',
    ].map(workspace => ({ workspace, text: 'Private' }));
    expect(parkedDraftFolders({ entries }, '/team/demo', [], false)).toEqual([
      { workspace: '/b/two/Notes', label: 'two / Notes' },
      { workspace: '/a/one/notes', label: 'one / notes' },
    ]);
  });

  it('keeps exact local Windows keys and skips drive roots, aliases, remote paths and invalid proposals', () => {
    const entries = ['C:/', 'C:/team/One', 'C:/two.', 'C:/x:y', 'D:/external/青 User', 'D:/team/DEMO',
      'C:/work/trailing/', 'D:\\work\\slashes', '//server/share/team', '/work/foreign']
      .map(workspace => ({ workspace, text: 'Only a label' }));
    expect(parkedDraftFolders({ entries }, 'C:/team/one', [{ path: 'd:/team/demo' }], true))
      .toEqual([{ workspace: 'D:/external/青 User', label: '青 User' }]);
  });
});

describe('project draft records', () => {
  it('projects only saved text into an unconfirmed first message and keeps a separate editable tail', () => {
    const text = '  λ exact\n   keep spacing\n';
    const initial = patchDraft({ entries: [] }, workspace, { text, choice });
    expect(saveWorkspaceDrafts(initial)).toBe(true);
    const hold = draftDelivery(initial, workspace, text)!;
    const tail = patchDraft(initial, workspace, { text: 'Next input', queue: [item] });
    expect(replaceWorkspaceDrafts(initial, tail, workspace, undefined, hold)).toBe(true);
    expect(draftAt(tail, workspace)?.queue).toEqual([item]);
    const saved = draftAt(loadWorkspaceDrafts(), workspace)!;
    expect(saved).toEqual({ workspace, choice, text: 'Next input', held: true, queue: [hold.pending, item] });
    expect(saved.queue![0].target).toBeUndefined();
    expect(saved.queue![0].delivery?.destination).toEqual({ workspace, kind: 'draft' });
    expect(replaceWorkspaceDrafts(tail, tail, workspace, hold)).toBe(true);
    expect(loadWorkspaceDrafts()).toEqual(tail);
    expect(replaceWorkspaceDrafts(tail, initial, workspace, hold)).toBe(false);
  });

  it('protects absolute owner, exact saved text, command flags, quote privacy and original queue order', () => {
    const row = { ...item, id: 'second', overrides: { agent: 'coach', model: null, subtask: true, title: 'Review' } };
    const book = patchDraft({ entries: [] }, workspace, { queue: [item, row], text: 'Public' });
    expect(saveWorkspaceDrafts(book)).toBe(true);
    expect(draftDelivery(book, '/another', 'Public')).toBeUndefined();
    expect(draftDelivery(book, workspace, 'Expanded content')).toBeUndefined();
    expect(draftDelivery(book, workspace, { ...row, overrides: { ...row.overrides, agent: 'replacement' } })).toBeUndefined();
    const hold = draftDelivery(book, workspace,
      { ...row, quotePreview: { source: 'Live only', count: 1, offset: 2 }, inPlace: true })!;
    expect(hold.pending).toEqual({ ...row, delivery: expect.any(Object) });
    const tail = patchDraft(book, workspace, { queue: [item] });
    expect(replaceWorkspaceDrafts(book, tail, workspace, undefined, hold)).toBe(true);
    expect(loadWorkspaceDrafts().entries[0].queue).toEqual([item, hold.pending]);
    for (const text of ['/secret NAME synthetic', '/goal do this', '/command', '!shell', '[image placeholder]']) {
      expect(draftDelivery(patchDraft(book, workspace, { text }), workspace, text)).toBeUndefined();
    }
  });

  it('refuses duplicate IDs, a full queue, project eviction, storage exhaustion and a changed attempt', () => {
    const saved = patchDraft({ entries: [] }, workspace, { text: 'Initial' });
    const hold = draftDelivery(saved, workspace, 'Initial')!;
    const full = Array.from({ length: MAX_QUEUE_ITEMS }, (_, id) => ({ ...item, id: String(id) }));
    expect(draftDelivery(patchDraft(saved, workspace, { queue: full }), workspace, 'Initial')).toBeUndefined();
    expect(saveWorkspaceDrafts(saved)).toBe(true);
    const added = Array.from({ length: MAX_DRAFT_ENTRIES }, (_, i) => ({ workspace: '/project/' + i, text: 'draft' }));
    const huge = Array.from({ length: 3 }, (_, i) => ({
      workspace: '/bulk/' + i, queue: full.map(row => ({ ...row, text: 'a'.repeat(MAX_DRAFT_LENGTH) })),
    }));
    for (const next of [{ entries: added }, { entries: huge },
      patchDraft(saved, workspace, { queue: full }),
      patchDraft(saved, workspace, { queue: [{ ...item, id: hold.pending.id }] })]) {
      expect(replaceWorkspaceDrafts(saved, next, workspace, undefined, hold)).toBe(false);
    }
    const storage = { getItem: () => localStorage.getItem(WORKSPACE_DRAFTS_KEY),
      setItem() { throw Error('full'); }, removeItem() {} };
    const empty = { entries: [] };
    expect(replaceWorkspaceDrafts(saved, empty, workspace, undefined, hold, storage)).toBe(false);
    expect(loadWorkspaceDrafts()).toEqual(saved);
    const other = draftDelivery(saved, workspace, 'Initial')!;
    expect(replaceWorkspaceDrafts(saved, empty, workspace, undefined, other)).toBe(true);
    expect(replaceWorkspaceDrafts(empty, empty, workspace, hold)).toBe(false);
    expect(loadWorkspaceDrafts().entries[0].queue).toEqual([other.pending]);
  });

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

describe('pending queue identity', () => {
  function setup() {
    const pending = new WorkspaceDraftQueues();
    const source = [{
      ...item, target: { kind: 'draft' as const, workspace },
      quotePreview: { count: 1, source: 'Selected file', offset: 1 },
      overrides: { agent: 'coach', model: null, subtask: false },
    }];
    const book = pending.patch({ entries: [] }, workspace, { queue: source });
    const row = draftAt(book, workspace)!;
    expect(row.queue).not.toBe(source);
    expect(pending.project(row)).toBe(source);
    return { book, pending, source, row };
  }

  it('retains exact objects on draft patches but never on serialized rows or a different controller', () => {
    const { book, pending, source, row } = setup();
    const other = pending.patch(book, '/other', { queue: [item] });
    const changed = pending.patch(other, workspace, { text: 'Independent composer text', choice });
    const current = draftAt(changed, workspace)!;
    expect(pending.project(current)).toBe(source);
    expect(pending.project(row)).not.toBe(source);
    expect(pending.project(draftAt(changed, '/other'))).not.toBe(source);
    expect(new WorkspaceDraftQueues().project(current)).not.toBe(source);
    expect(saveWorkspaceDrafts(changed)).toBe(true);
    const disk = draftAt(loadWorkspaceDrafts(), workspace)!;
    expect(pending.project(disk)).toEqual(current.queue);
    expect(pending.project(disk)?.[0]).not.toBe(source[0]);
    expect(JSON.stringify(localStorage)).not.toContain('Selected file');
    const replacement = pending.patch(changed, workspace, { queue: disk.queue });
    expect(pending.project(draftAt(replacement, workspace))?.[0]).not.toBe(source[0]);
  });

  it.each([
    'workspace', 'route', 'row', 'override', 'reordered', 'quote', 'saved', 'same id',
  ])('refuses changed %s data even when the original ID is present', kind => {
    const { pending, source, row } = setup();
    switch (kind) {
      case 'workspace': row.workspace = '/other'; break;
      case 'route': source[0].target.workspace = '/other'; break;
      case 'row': source[0].text += ' changed'; break;
      case 'override': source[0].overrides.agent = 'build'; break;
      case 'reordered': source.unshift({ ...source[0], id: 'other' }); break;
      case 'quote': source[0].quotePreview.offset += 1; break;
      case 'saved': row.queue![0].createdAt++; break;
      case 'same id': row.queue![0] = { ...row.queue![0] }; break;
    }
    expect(pending.project(row)).toBe(row.queue);
    row.workspace = workspace;
    expect(pending.project(row)).not.toBe(source);
  });

  it('cannot reintroduce an unvalidated row, foreign route or trimmed content', () => {
    const pending = new WorkspaceDraftQueues();
    for (const queue of [
      [item, item], [{ ...item, text: ' Review ' }],
      [{ ...item, target: { kind: 'draft' as const, workspace: '/other' } }],
      [{ ...item, id: ' ' }], [{ ...item, text: '/secret example' }],
    ]) {
      const draft = draftAt(pending.patch({ entries: [] }, workspace, { queue }), workspace);
      expect(pending.project(draft)).not.toBe(queue);
    }
  });
});
