import { describe, expect, it } from 'vitest';
import type { MessageDto, MessagePart, SessionDetail } from '../contract';
import { overlayLiveSessionExtras } from '../lib/backgroundSessions';
import { displaySummary, projectTodos, restoreTodos } from '../lib/todos';
import {
  applyAgentEvent, beginOptimisticTurn, selectTool, selectedTool, stateFromSessionDetail,
  stateFromSnapshot, type WorkbenchState,
} from '../lib/workbench';
import {
  assistantMessage, compactionPart, NOW, session, SESSION_ID, SESSION_ID_2, snapshot,
  toolCallPart, toolMessage, toolResultPart, userMessage,
} from './fixtures';

const task = (content: string) => ({ content, status: 'pending' as const });
const call = (id: string, rows: unknown) => toolCallPart(id, 'todowrite', { todos: rows });
const result = (id: string) => toolResultPart(id, 'todowrite', 'raw output must never render');
const batch = (key: string, calls: MessagePart[], results: MessagePart[]): MessageDto[] => [
  assistantMessage('a-' + key, calls),
  toolMessage('r-' + key, results),
];
const saved = batch('saved', [call('call-1', [{ id: 'private-id', ...task('First') }])], [result('call-1')]);
const prior = [userMessage('prompt', 'Inspect logs'), ...saved];
const restored = (messages: MessageDto[]) => restoreTodos(SESSION_ID, messages).todos.map((todo) => todo.content);
const live = (board: WorkbenchState, content: string, id = SESSION_ID) => applyAgentEvent(board, {
  type: 'todo_list_updated', session_id: id,
  todos: content ? [{ id: 'private-id', ...task(content) }] : [],
});

describe('saved working plan', () => {
  it('recovers the last successful call in assistant order within each exact adjacent batch', () => {
    const next = batch('next', [
      call('call-1', [task('Second')]), toolCallPart('file', 'read', { path: 'build.rs' }),
      call('third', [task('Third')]), call('fail', [task('Denied')]),
    ], [
      result('third'), toolResultPart('file', 'read', 'text'), result('call-1'),
      toolResultPart('fail', 'todowrite', 'failed', true),
    ]);
    expect(restored([...prior, ...next])).toEqual(['Third']);
    expect(restored([...prior, ...next, ...batch('clear', [call('clear', [])], [result('clear')])])).toEqual([]);
    expect(restored(prior)).toEqual(['First']);
  });

  it('ignores detached, failed, hidden, reordered-across-message and ambiguous evidence', () => {
    const request = assistantMessage('write', [call('call-1', [task('Unsupported')])]);
    const reply = toolMessage('reply', [result('call-1')]);
    const ignored: MessageDto[][] = [
      [request], [reply], [reply, request], [request, userMessage('prompt2', 'Other'), reply],
      [{ ...request, role: 'user' }, reply], [request, { ...reply, role: 'assistant' }],
      [request, { ...reply, id: request.id }],
      [Object.assign({}, request, { hidden: true }), reply],
      [request, Object.assign({}, reply, { visible: false })],
      [request, toolMessage('wrong', [result('different')])],
      [request, toolMessage('other', [toolResultPart('call-1', 'read', '{}')])],
      [request, toolMessage('clipped', [toolResultPart('call-1', 'todowrite', '...', false, true)])],
      [request, toolMessage('failed', [toolResultPart('call-1', 'todowrite', 'ok', true)])],
      [request, toolMessage('double', [result('call-1'), result('call-1')])],
      [assistantMessage('double', [...request.parts, toolCallPart('call-1', 'read', {})]), reply],
      batch('blank', [call(' ', [task('Missing ID')])], [result(' ')]),
      batch('case', [toolCallPart('c', 'TodoWrite', { todos: [task('Case')] })], [result('c')]),
    ];
    for (const rows of ignored) {
      expect(restored(rows)).toEqual([]);
      expect(restored([...prior, ...rows])).toEqual(['First']);
    }
  });

  it('fails closed on foreign history, even when only one message is foreign', () => {
    expect(restoreTodos(null, prior).todos).toEqual([]);
    expect(restoreTodos(SESSION_ID_2, prior).todos).toEqual([]);
    for (const index of [0, 1, 2]) {
      const mixed = prior.map((row, i) => i === index ? { ...row, session_id: SESSION_ID_2 } : row);
      expect(restored(mixed)).toEqual([]);
    }
  });

  it('accepts omitted IDs and never uses supplied values as keys, status or labels', () => {
    const rows = [task('First'), { id: '1', ...task('Second') },
      { id: '__proto__', content: 'Review', status: 'completed', additional: 'inert' }];
    expect(projectTodos(rows, 'history').todos).toEqual([
      { id: '1', ...task('First') }, { id: '2', ...task('Second') },
      { id: '3', content: 'Review', status: 'completed' },
    ]);
  });

  it('does not resurrect previous rows after a malformed successful replacement', () => {
    const rows = Array.from({ length: 256 }, (_, i) => ({ id: String(i), ...task('Review') }));
    for (const bad of [
      undefined, null, {}, '[]', [null], [{}], [{ ...task('missing'), content: null }],
      [{ ...task('status'), status: 'finished' }], [{ ...task('bad'), id: null }],
      [{ ...task('bad'), id: 4 }], [{ ...task('bad'), id: '   ' }], [{ ...task('bad'), id: 'a\nb' }],
      [{ ...task('bad'), id: 'é'.repeat(129) }], [...rows, rows[4]],
      [task('🗂'.repeat(257))], Array(513).fill(task('extra')), Array(40).fill(task('a'.repeat(1024))),
    ]) {
      expect(restored([...prior, ...batch('bad', [call('replace', bad)], [result('replace')])])).toEqual([]);
    }
  });

  it('accepts the host projection with null older calls and IDs added to a label-limit list', () => {
    const rows = Array.from({ length: 32 }, (_, i) => ({
      ...task('🗂'.repeat(256)), id: String(i + 1),
    }));
    const projected = [
      ...batch('old', [toolCallPart('a', 'todowrite', null)], [toolResultPart('a', 'todowrite', '')]),
      ...batch('new', [call('b', rows)], [toolResultPart('b', 'todowrite', '')]),
    ];
    expect(restored(projected)).toHaveLength(32);
    expect(restored([...projected, ...batch('blocked', [toolCallPart('c', 'todowrite', null)], [result('c')])])).toEqual([]);
    expect(projectTodos([...rows, task('x')], 'live').todos).toEqual([]);
  });

  it('chooses the first running task before pending and counts the whole list without retaining more labels', () => {
    const rows = [
      task('Pending'), { ...task('Done'), status: 'completed' },
      { ...task('First in flight'), status: 'in_progress' }, { ...task('Later'), status: 'in_progress' },
    ];
    for (const source of ['history', 'live'] as const) {
      expect(projectTodos(rows, source).todoInfo?.current).toEqual({ index: 2, running: 2 });
      expect(projectTodos(rows.slice(0, 2), source).todoInfo?.current).toEqual({ index: 0, running: 0 });
      expect(projectTodos([rows[1], { ...task('Stopped'), status: 'cancelled' }], source)
        .todoInfo?.current).toBeUndefined();
      const limited = projectTodos([...Array(300).fill(rows[1]), rows[2]], source);
      expect(limited.todoInfo?.current).toEqual({ index: 300, running: 1 });
      expect(JSON.stringify(limited)).not.toContain('First in flight');
      expect(projectTodos([], source).todoInfo?.current).toBeUndefined();
    }
  });

  it('keeps sensitive, bidi and nonprinting labels off both surfaces', () => {
    const unsafe = ['Authorization', 'bearer abc', 'x-api-key', 'private key', 'secret', 'token',
      'ghp_sample', 'https://name@host.example', 'x\u202ey', 'line\tone', 'x\ufeffy', 'x\u200by', '  '];
    for (const source of ['history', 'live'] as const) {
      const view = projectTodos(unsafe.map(task), source);
      expect(view.todos.map((todo) => todo.content)).toEqual(unsafe.map(() => '[label hidden]'));
    }
  });

  it('protects the ledger and Inspector even through stale tool selections and legacy compacted rows', () => {
    const summary = 'Earlier work.\n\n## Current todo list\n- [pending] private text (id: private-id)';
    const rows = [...prior, { ...userMessage('compact', ''), parts: [compactionPart(summary)] }];
    const board = stateFromSnapshot(snapshot({ messages: rows }));
    expect(selectedTool(selectTool(board, 'call-1'))).toBeNull();
    expect(board.turns[0].tools[0]).toMatchObject({ callId: 'call-1', name: 'todowrite', arguments: null, output: '' });
    expect(JSON.stringify(board)).not.toMatch(/private-id|private text|raw output/);
    expect(displaySummary(summary)).toBe('Earlier work.\n\nTask list omitted. Review tasks in the Inspector.');
    expect(displaySummary('My own ## Current todo list')).toBe('My own ## Current todo list');

    let running = beginOptimisticTurn(board, 'Continue', NOW);
    const event = { session_id: SESSION_ID, message_id: 'a-live', call_id: 'live', name: 'todowrite' };
    running = applyAgentEvent(running, { ...event, type: 'tool_call_started', arguments: { todos: [task('private text')] } });
    running = applyAgentEvent(running, { type: 'tool_call_progress', session_id: SESSION_ID, call_id: 'live', delta: 'private text' });
    running = applyAgentEvent(running, { ...event, type: 'tool_call_completed',
      output: 'raw output', diff: 'private text', truncated: false, is_error: false });
    running = applyAgentEvent(running, { type: 'context_compacted', session_id: SESSION_ID,
      summary, compacted_up_to_message_id: 'prompt' });
    expect(JSON.stringify(running)).not.toMatch(/private-id|private text|raw output/);
  });
});

describe('working plan ownership across transitions', () => {
  const loaded = stateFromSnapshot(snapshot({ messages: prior }));
  const running = snapshot({ busy: true, running_session_id: SESSION_ID, messages: prior });
  const active = stateFromSnapshot(running);
  const later = batch('next', [call('new', [task('Latest')])], [result('new')]);

  it('restores on cold boot, reload, switch, and rewind without carrying unrelated data', () => {
    expect(loaded.todos[0].content).toBe('First');
    const latest = stateFromSnapshot(snapshot({ messages: [...prior, ...later] }), loaded, { fresh: true });
    expect(latest.todos[0].content).toBe('Latest');
    const other: SessionDetail = {
      ...snapshot(), session: session({ id: SESSION_ID_2 }),
      messages: later.map((row) => ({ ...row, session_id: SESSION_ID_2 })),
    };
    const switched = stateFromSessionDetail(loaded, other);
    expect(switched.todos[0].content).toBe('Latest');
    expect(stateFromSessionDetail(switched, { ...other, messages: [] }).todos).toEqual([]);
    expect(stateFromSnapshot(snapshot({ messages: prior }), switched).todos[0].content).toBe('First');
    expect(stateFromSnapshot(snapshot({ messages: prior }), latest, { resetTodos: true }).todos[0].content).toBe('First');
    expect(stateFromSnapshot(snapshot({ messages: prior.slice(0, 1) }), latest).todos).toEqual([]);
  });

  it('keeps a live replacement or clear when a delayed snapshot or hidden cache arrives mid-turn', () => {
    for (const content of ['Live', '']) {
      const updated = live(active, content);
      const expected = content ? ['Live'] : [];
      for (const board of [
        stateFromSnapshot(running, updated),
        stateFromSessionDetail(updated, { ...running, session: session() }),
        overlayLiveSessionExtras(active, updated),
      ]) expect(board.todos.map((todo) => todo.content)).toEqual(expected);
      expect(stateFromSnapshot(running, updated, { resetTodos: true }).todos[0].content).toBe('First');
      const settled = stateFromSnapshot(snapshot({ messages: [...prior, ...later] }), updated);
      expect(settled.todos[0].content).toBe('Latest');
      expect(overlayLiveSessionExtras(settled, active).todos).toEqual(settled.todos);
      expect(overlayLiveSessionExtras(settled, updated).todos).toEqual(settled.todos);
    }
  });

  it('clears invalid live replacements and stale request identities on delayed reloads', () => {
    const updated = live(active, 'Live');
    const invalid = applyAgentEvent(updated, {
      type: 'todo_list_updated', session_id: SESSION_ID,
      todos: [{ ...task('invalid'), id: '' }],
    });
    expect(stateFromSnapshot(running, invalid).todos).toEqual([]);
    const changed = { ...running, messages: [userMessage('other', 'New prompt'), ...saved] };
    expect(stateFromSnapshot(changed, updated).todos).toEqual(loaded.todos);
    const recreated = applyAgentEvent(updated, {
      type: 'session_created', session_id: SESSION_ID, mode: 'build', parent_id: null,
      workspace_path: updated.workspacePath, model_id: 'test', created_at: 2, title: 'New owner',
    });
    expect(recreated.todos).toEqual([]);
  });

  it('rejects stale owners, mixed sessions, late events and empty draft adoption', () => {
    const updated = live(active, 'Live');
    expect(live(loaded, 'Late')).toBe(loaded);
    expect(live(active, 'Other', SESSION_ID_2)).toBe(active);
    const draft = stateFromSnapshot(snapshot({ session: null }));
    expect(live(draft, 'Other')).toBe(draft);
    for (const fields of [{ workspace_path: '/other' }, { session: session({ created_at: 2 }) }]) {
      expect(stateFromSnapshot({ ...running, ...fields }, updated).todos).toEqual(loaded.todos);
    }
    expect(overlayLiveSessionExtras(active, { ...updated, workspacePath: '/other' }).todos).toEqual(loaded.todos);
    expect(stateFromSnapshot({ ...running, messages: [...prior, userMessage('bad', 'foreign', NOW, SESSION_ID_2)] }, updated).todos).toEqual([]);
    expect(stateFromSnapshot({ ...running, session: null }, updated).todos).toEqual([]);
  });
});
