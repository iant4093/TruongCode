import { afterEach, expect, it, vi } from 'vitest';
import { createTurn, type ReasoningBlock, type ToolStepView } from '../lib/ledger';
import * as recordings from '../lib/recordings';
import { COMPACT, type TimelineDetail } from '../lib/timelineDetail';
import { TimelineDisclosures } from '../lib/timelineDisclosure';
import { CHILD_SESSION_ID, MESSAGE_ID, MESSAGE_ID_2, NOW, SESSION_ID, SESSION_ID_2, session } from './fixtures';

afterEach(() => { vi.restoreAllMocks(); });

const home = '/private/project';
const manual = { open: true, previews: { 1: true } };
function view({ worker = false, workspace = home, id = SESSION_ID, index = 0 } = {}) {
  const parent = session({ id });
  const activeSession = worker ? session({ id: CHILD_SESSION_ID, parent_id: id }) : parent;
  const prompt = index ? '44444444-4444-4444-8444-' + String(index).padStart(12, '0') : MESSAGE_ID;
  const turn = createTurn('turn-' + prompt, { id: prompt, createdAt: NOW, text: 'private request' }, NOW);
  const block: ReasoningBlock = {
    kind: 'reasoning', seq: 0, messageId: MESSAGE_ID_2, id: 'reasoning', text: 'private reasoning',
  };
  const tool: ToolStepView = {
    name: 'read', messageId: MESSAGE_ID_2, callId: 'opaque-1', resultId: SESSION_ID_2, seq: 1,
    arguments: { path: 'index.ts' }, argumentsText: '{"path":"index.ts"}',
    status: 'completed', output: 'private content', progress: '', truncated: false, isError: false, images: [],
    diff: null, durationMs: null, startedAt: null, finishedAt: null,
  };
  turn.status = 'completed';
  turn.blocks.push(block);
  turn.tools.push(tool);
  return {
    board: { activeSession, activeSessionId: activeSession.id, workspacePath: workspace,
      sessions: worker ? [parent, activeSession] : [parent], turns: [turn] },
    preferences: { ...COMPACT } as TimelineDetail,
    tools: { kind: 'tools' as const, rows: turn.tools, turn, placement: 'grouped' as const },
    reasoning: { kind: 'reasoning' as const, turn, block, placement: 'grouped' as const },
    tool, block, turn, parent,
  };
}

it('binds a manual command preview to the precise exit code, including successful and legacy rows', async () => {
  const command = (exitCode?: number) => {
    const state = view();
    const args = { command: 'test' };
    Object.assign(state.tool, {
      name: 'bash', arguments: args, argumentsText: JSON.stringify(args),
      exitCode, status: exitCode ? 'error' : 'completed',
    });
    return state;
  };
  for (const code of [2, 0, undefined]) {
    const store = new TimelineDisclosures();
    const before = command(code);
    store.bind(() => before).change(before.tools, manual);
    const after = command(code);
    expect(await store.bind(() => after).restore(after.tools)).toEqual(manual);
    const changed = command(code === 2 ? 3 : code === 0 ? undefined : 0);
    expect(await store.bind(() => changed).restore(changed.tools)).toBeNull();
  }
});

it.each([false, true])('retains only intentional choices in the same chat (worker %s)', async worker => {
  const store = new TimelineDisclosures();
  const initial = view({ worker });
  const changes = store.bind(() => initial);
  const digests = vi.spyOn(recordings, 'attachmentDigest');
  expect(changes.restore(initial.tools)).toBeNull();
  expect(changes.restore(initial.reasoning)).toBeNull();
  expect(digests).not.toHaveBeenCalled();
  changes.change(initial.tools, manual);
  changes.change(initial.reasoning, { open: true });
  for (const other of [view({ worker: !worker }), view({ worker, workspace: '/elsewhere' })]) {
    const controls = store.bind(() => other);
    expect(controls.restore(other.tools)).toBeNull();
    expect(controls.restore(other.reasoning)).toBeNull();
  }
  expect(digests).toHaveBeenCalledTimes(2);
  const next = view({ worker });
  const restored = store.bind(() => next);
  expect(await restored.restore(next.tools)).toEqual(manual);
  expect(await restored.restore(next.reasoning)).toMatchObject({ open: true });
  store.forget(home, [next.board.activeSessionId]);
  expect(restored.restore(next.tools)).toBeNull();
  expect(restored.restore(next.reasoning)).toBeNull();
});

it.each(['session', 'parent', 'orphan', 'cycle', 'duplicate', 'moved', 'time', 'partial', 'streaming'] as const)(
  'cannot carry choices to a replacement %s owner', async change => {
    const store = new TimelineDisclosures();
    const one = view({ worker: true });
    const first = store.bind(() => one);
    first.change(one.tools, manual);
    first.change(one.reasoning, { open: true });
    const next = view({ worker: true });
    switch (change) {
      case 'session': next.board.activeSession.created_at++; break;
      case 'parent': next.parent.created_at++; break;
      case 'orphan': next.board.sessions.shift(); break;
      case 'cycle': next.parent.parent_id = next.board.activeSession.id; break;
      case 'duplicate': next.board.sessions.push({ ...next.board.activeSession }); break;
      case 'moved': next.parent.id = SESSION_ID_2; next.board.activeSession.parent_id = SESSION_ID_2; break;
      case 'time': next.turn.startedAt = NOW + 1; next.turn.request!.createdAt = NOW + 1; break;
      case 'partial': next.turn.steerPending = true; break;
      case 'streaming': next.turn.status = 'streaming'; break;
    }
    store.reconcile(next.board, next.preferences);
    const controls = store.bind(() => next);
    expect(await controls.restore(next.tools)).toBeNull();
    expect(await controls.restore(next.reasoning)).toBeNull();
    expect(first.restore(one.tools)).toBeNull();
  },
);

it.each(['result', 'arguments', 'diff', 'output', 'error', 'image', 'truncated', 'duplicate', 'new', 'missing', 'over'] as const)(
  'does not expose the previous preview after a %s change', async change => {
    const store = new TimelineDisclosures();
    const initial = view();
    store.bind(() => initial).change(initial.tools, manual);
    const current = view();
    const { tool, turn } = current;
    switch (change) {
      case 'result': tool.resultId = MESSAGE_ID; break;
      case 'arguments': tool.argumentsText = '{"path":"other.ts"}'; break;
      case 'diff': tool.diff = 'other changes'; break;
      case 'output': tool.output += ' changed'; break;
      case 'error': tool.isError = true; break;
      case 'image': tool.images.push({ media_type: 'image/png', data: 'AAAA' }); break;
      case 'truncated': tool.truncated = true; break;
      case 'duplicate': turn.tools.push({ ...tool, seq: 2 }); break;
      case 'new': turn.tools.push({ ...tool, callId: 'new', seq: 2 }); break;
      case 'missing': delete tool.resultId; break;
      case 'over': tool.output = '🌲'.repeat(40000); break;
    }
    expect(await store.bind(() => current).restore(current.tools)).toBeNull();
    expect(store.bind(() => initial).restore(initial.tools)).toBeNull();
  },
);

it('invalidates a rewritten reasoning block without discarding unrelated groups', async () => {
  const store = new TimelineDisclosures();
  const initial = view();
  const controls = store.bind(() => initial);
  controls.change(initial.tools, manual);
  controls.change(initial.reasoning, { open: true });
  const newer = view();
  newer.block.text = 'different content';
  const restored = store.bind(() => newer);
  expect(await restored.restore(newer.reasoning)).toBeNull();
  expect(await restored.restore(newer.tools)).toEqual(manual);
  store.reconcile(newer.board, { ...newer.preferences, timelineNotices: 'hidden' });
  expect(await restored.restore(newer.tools)).toEqual(manual);
  store.reconcile(newer.board, { ...newer.preferences, timelineTools: 'separate' });
  store.reconcile(newer.board, newer.preferences);
  expect(restored.restore(newer.tools)).toBeNull();
});

it.each(['owner', 'user', 'deleted', 'setting', 'unavailable'] as const)(
  'a delayed response cannot undo an intervening %s action', async mode => {
    const store = new TimelineDisclosures();
    const chat = view();
    let current: typeof chat | null = chat;
    const controls = store.bind(() => current);
    let finish!: (value: string | null) => void;
    vi.spyOn(recordings, 'attachmentDigest').mockResolvedValueOnce('same')
      .mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    controls.change(chat.tools, manual);
    const pending = controls.restore(chat.tools);
    expect(pending).not.toBeNull();
    if (mode === 'owner') current = view({ workspace: '/other' });
    if (mode === 'user') controls.change(chat.tools, { open: false });
    if (mode === 'deleted') store.forget(home, [SESSION_ID]);
    if (mode === 'setting') store.reconcile(chat.board, { ...chat.preferences, timelineTools: 'hidden' });
    finish(mode === 'unavailable' ? null : 'same');
    expect(await pending).toBeNull();
  },
);

it('bounds the latest manual choices per chat and across the window', async () => {
  const store = new TimelineDisclosures();
  const all = Array.from({ length: 13 }, (_, index) => view({ index }));
  const choose = (chat: ReturnType<typeof view>) => store.bind(() => chat).change(chat.tools, manual);
  for (const chat of all) choose(chat);
  expect(store.bind(() => all[0]!).restore(all[0]!.tools)).toBeNull();
  expect(await store.bind(() => all[1]!).restore(all[1]!.tools)).toEqual(manual);
  for (let i = 0; i < 64; i++) choose(view({ workspace: home + '/' + i }));
  expect(store.bind(() => all[12]!).restore(all[12]!.tools)).toBeNull();
});
