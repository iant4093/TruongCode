import { expect, it } from 'vitest';
import type { MessagePart } from '../contract';
import { buildTurnsFromMessages, collectToolExtras } from '../lib/ledger';
import { assistantMessage, compactionPart, stepMetaPart, toolCallPart, toolMessage, toolResultPart, userMessage } from './fixtures';

it('updates duplicate starts in place, assigns results to the latest owner and clears the lookup at a new turn', () => {
  const history = [
    userMessage('first', 'read'),
    assistantMessage('a', [
      toolCallPart('call', 'read', { path: 'first' }),
      toolCallPart('call', 'read', { path: 'new' }),
    ]),
    toolMessage('r1', [toolResultPart('call', 'read', 'result1')]),
    assistantMessage('b', [toolCallPart('call', 'read', { path: 'second' })]),
    toolMessage('r2', [toolResultPart('call', 'read', 'result2')]),
    userMessage('next', 'Again'),
    toolMessage('orphan', [toolResultPart('call', 'bash', 'first'), toolResultPart('call', 'bash', 'latest')]),
  ];
  const [first, next] = buildTurnsFromMessages(history);
  expect(first.tools.map(({ messageId, arguments: args, output }) => [messageId, args, output])).toEqual([
    ['a', { path: 'new' }, 'result1'], ['b', { path: 'second' }, 'result2'],
  ]);
  expect(next.tools).toMatchObject([{ messageId: null, arguments: null, output: 'latest' }]);
  const extras = collectToolExtras([first]);
  first.tools[0].diff = 'only a';
  first.tools[1].durationMs = 42;
  const [again, orphan] = buildTurnsFromMessages(history, extras);
  expect(extras.has('call')).toBe(false);
  expect(orphan.tools[0]).toMatchObject({ messageId: null, durationMs: null, diff: null });
  const [replacement] = buildTurnsFromMessages([
    userMessage('new', 'retry'), assistantMessage('third', [toolCallPart('call', 'edit', {})]),
  ], extras);
  expect(replacement.tools[0]).toMatchObject({ messageId: 'third', durationMs: null, diff: null });
  expect(again.tools.map(({ diff, durationMs }) => [diff, durationMs])).toEqual([['only a', null], [null, 42]]);
});

it('indexes foreground shells by both assistant and call and does not mark completed, background or other tools', () => {
  const [turn] = buildTurnsFromMessages([
    userMessage('q', 'run'),
    assistantMessage('a', [toolCallPart('same', 'bash', {})]),
    assistantMessage('b', [toolCallPart('same', 'bash', {}), toolCallPart('done', 'bash', {}),
      toolCallPart('read', 'read', {})]),
    toolMessage('result', [toolResultPart('done', 'bash', 'completed')]),
  ], undefined, [['b', 'same'], ['b', 'done'], ['b', 'read']]);
  expect(turn.tools.map(({ messageId, callId, progress }) => [messageId, callId, progress])).toEqual([
    ['a', 'same', ''], ['b', 'same', 'Running in foreground'], ['b', 'done', ''], ['b', 'read', ''],
  ]);
});

it('keeps key reads linear for a single long batch of calls, results and foreground shells', () => {
  function readsFor(length: number) {
    let reads = 0;
    const tracked = (part: MessagePart, id: string) => Object.defineProperty(part, 'call_id', {
      get: () => { reads++; return id; },
    });
    const ids = Array.from({ length }, (_, i) => 'tool-' + i);
    const shells = new Proxy(ids.map((id): [string, string] => ['owner', id]), {
      get(target, property, receiver) {
        reads++;
        return Reflect.get(target, property, receiver);
      },
    });
    const [turn] = buildTurnsFromMessages([
      userMessage('q', 'run'),
      assistantMessage('owner', ids.map((id) => tracked(toolCallPart(id, 'bash', {}), id))),
      toolMessage('results', ids.slice(0, length / 2).map((id) => tracked(toolResultPart(id, 'bash', id), id))),
    ], undefined, shells);
    expect(turn.tools).toHaveLength(length);
    expect(turn.tools[0].output).toBe(ids[0]);
    expect(turn.tools.at(-1)?.progress).toBe('Running in foreground');
    return reads;
  }
  const small = readsFor(256);
  const large = readsFor(2048);
  expect(large).toBeLessThanOrEqual(small * 9);
  expect(large).toBeLessThan(2048 * 20);
});

it('checks compaction once per message even with many step summaries and excludes those tokens', () => {
  let reads = 0;
  const parts = new Proxy([...Array.from({ length: 1024 }, () => stepMetaPart()), compactionPart('summary')], {
    get(target, property, receiver) {
      reads++;
      return Reflect.get(target, property, receiver);
    },
  });
  const [turn] = buildTurnsFromMessages([
    userMessage('q', 'run'), assistantMessage('metadata', parts),
    assistantMessage('normal', [stepMetaPart(), stepMetaPart()]),
  ]);
  expect(turn.steps).toBe(1);
  expect(turn.usage.inputTokens).toBe(100);
  expect(reads).toBeLessThan(1024 * 8);
});

it('uses a bounded number of ID reads per ambiguous pair in a large reversed result batch', () => {
  let reads = 0;
  const repeat = (part: MessagePart, id: string) => Object.defineProperty(part, 'call_id', {
    get: () => { reads++; return id; },
  });
  const ids = Array.from({ length: 1_024 }, (_, index) => 'pair-' + index);
  const [turn] = buildTurnsFromMessages([
    userMessage('q', 'inspect'),
    assistantMessage('calls', ids.flatMap(id => [
      repeat(toolCallPart(id, 'read', { path: 'one' }), id),
      repeat(toolCallPart(id, 'read', { path: 'two' }), id),
    ])),
    toolMessage('answers', ids.slice().reverse().flatMap(id => [
      repeat(toolResultPart(id, 'read', 'first'), id), repeat(toolResultPart(id, 'read', 'second'), id),
    ])),
  ]);
  expect(turn.tools.map(tool => tool.callId)).toEqual(ids);
  expect(turn.tools.every(tool => tool.status === 'unknown' && tool.conflictingResults)).toBe(true);
  expect(reads).toBeLessThan(ids.length * 24);
});
