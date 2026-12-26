import { expect, it } from 'vitest';
import { mergeLiveTurns } from '../lib/backgroundSessions';
import { buildTurnsFromMessages, createTurn, type TurnView } from '../lib/ledger';
import { stateFromSnapshot } from '../lib/workbench';
import { assistantMessage, snapshot, toolCallPart, toolMessage, toolResultPart, userMessage } from './fixtures';

function turn(id: string, requestId: string | null, stamp = 0, text = 'repeat', steered = false): TurnView {
  return {
    ...createTurn(id, { id: requestId, text, createdAt: null, steered }, null),
    status: 'completed', steps: stamp,
  };
}

it('reconciles reports by a unique message and turn only, never empty prompt text', () => {
  const notice = (stamp: number) => {
    const row = turn('turn-first', 'first', stamp, '');
    row.request!.report = { label: 'Shell finished' };
    return row;
  };
  const saved = notice(0);
  const media = turn('optimistic', null, 1, '');
  const report = notice(2);
  const other = turn('turn-first', 'first', 3, 'stale');
  const merge = (...turns: TurnView[]) => mergeLiveTurns([], [saved], { turns, streamingTurnId: null }).turns;
  expect(merge(media)).toEqual([saved, media]);
  expect(merge(media, report).map(row => row.steps)).toEqual([2, 1]);
  expect(merge(report, notice(3))).toEqual([saved]);
  expect(merge(report, other)).toEqual([saved]);
  expect(merge({ ...report, id: 'changed' })).toEqual([saved]);
  expect(mergeLiveTurns([], [other], { turns: [report], streamingTurnId: null }).turns).toEqual([other]);
});

it('uses first available turn id, then request id, then provisional text with a separate steer queue', () => {
  const history = [
    turn('saved-a', 'a'), turn('saved-b', 'b'), turn('saved-c', 'c'),
    turn('saved-d', 'd', 0, 'repeat', true), turn('saved-e', 'e'), turn('saved-f', 'f'),
  ];
  const live = [
    turn('optimistic', null, 1), turn('same-request', 'a', 2), turn('saved-a', 'a', 3),
    turn('steer', null, 4, 'repeat', true), turn('pending', null, 5),
    turn('matching-b', 'b', 6), turn('also-b', 'b', 7), turn('different', 'other', 8),
  ];
  const merged = mergeLiveTurns([], history, { turns: live, streamingTurnId: 'pending' });
  expect(merged.turns.map((item) => item.steps)).toEqual([3, 6, 1, 4, 5, 0, 2, 7, 8]);
  expect(merged.turns.slice(0, 6).map((item) => item.request?.id)).toEqual(['a', 'b', 'c', 'd', 'e', 'f']);
  expect(merged.streamingTurnId).toBe('saved-e');
  expect(merged.turns[5]).toBe(history[5]);
  expect(merged.turns[6]).toBe(live[1]);
});

it('never crosses known request ids on a turn id collision and consumes a match through all its keys', () => {
  const history = [turn('collision', 'a'), turn('collision', 'b'), turn('other', 'a'), turn('last', 'c')];
  const live = [
    turn('collision', 'unrelated', 1), turn('collision', 'b', 2),
    turn('collision', 'a', 3), turn('elsewhere', 'a', 4),
  ];
  const merged = mergeLiveTurns([], history, { turns: live, streamingTurnId: 'elsewhere' });
  expect(merged.turns.map((item) => item.steps)).toEqual([3, 2, 4, 0, 1]);
  expect(merged.turns[3]).toBe(history[3]);
  expect(merged.turns[4]).toBe(live[0]);
  expect(merged.streamingTurnId).toBe('other');
});

it('keeps first-match order for mixed collisions, missing requests, repeated messages and steers', () => {
  // Independent scan oracle on a deliberately small, collision-heavy fixture.
  const row = (i: number, stamp: number) => {
    const item = turn('turn-' + (i % 7), i % 3 ? 'request-' + (i % 13) : null,
      stamp, 'prompt-' + (i % 5), i % 2 === 1);
    if (i % 17 === 0) item.request = null;
    return item;
  };
  const live = Array.from({ length: 101 }, (_, i) => row(i * 19, i + 1));
  const history = Array.from({ length: 97 }, (_, i) => row(i * 11, 0));
  const available = [...live];
  const expected = history.map((saved) => {
    const request = saved.request;
    const direct = available.find((current) => current.id === saved.id &&
      (current.request?.id == null || request?.id == null || request.id === current.request.id));
    const byRequest = request?.id == null ? null : available.find((item) => item.request?.id === request.id);
    const hit = direct ?? byRequest ?? available.find((item) => request && item.request?.id === null &&
      item.request.text === request.text && item.request.steered === request.steered);
    if (!hit) return 0;
    available.splice(available.indexOf(hit), 1);
    return hit.steps;
  });
  const result = mergeLiveTurns([], history, { turns: live, streamingTurnId: null });
  expect(result.turns.map((item) => item.steps)).toEqual([...expected, ...available.map((item) => item.steps)]);
});

it('preserves unchanged cards and applies each reused tool id’s extras to its own assistant step', () => {
  const messages = [
    userMessage('early', 'Earlier'), userMessage('new', 'Edit'),
    assistantMessage('owner1', [toolCallPart('same', 'edit', { path: 'one' })]),
    toolMessage('result1', [toolResultPart('same', 'edit', 'one')]),
    assistantMessage('owner2', [toolCallPart('same', 'edit', { path: 'two' })]),
    toolMessage('result2', [toolResultPart('same', 'edit', 'two')]),
    assistantMessage('owner3', [toolCallPart('different', 'read', {})]),
  ];
  const history = buildTurnsFromMessages(messages);
  const live = buildTurnsFromMessages([...messages,
    assistantMessage('owner4', [toolCallPart('same', 'edit', { path: 'four' })])]);
  live[1].tools[0].diff = 'first';
  live[1].tools[1].durationMs = 120;
  live[1].tools[3].diff = 'extra';
  const result = mergeLiveTurns(messages, history, { turns: live, streamingTurnId: null });
  expect(result.turns[0]).toBe(history[0]);
  expect(result.turns[1].request).toBe(history[1].request);
  expect(result.turns[1].blocks).toBe(history[1].blocks);
  expect(result.turns[1].tools[2]).toBe(history[1].tools[2]);
  expect(result.turns[1].tools.map((tool) => [tool.messageId, tool.output, tool.diff, tool.durationMs])).toEqual([
    ['owner1', 'one', 'first', null], ['owner2', 'two', null, 120],
    ['owner3', '', null, null], ['owner4', '', 'extra', null],
  ]);
  expect(history[1].tools).toHaveLength(3);
  expect(history[1].tools[0].diff).toBeNull();
  expect(mergeLiveTurns(messages, history, { turns: buildTurnsFromMessages(messages), streamingTurnId: null })
    .turns[1]).toBe(history[1]);
});

it('does not reuse streaming content or a stop notice for a replaced prompt at the same snapshot index', () => {
  const first = stateFromSnapshot(snapshot({ messages: [userMessage('new', 'same')], busy: true }),
    stateFromSnapshot(snapshot({ messages: [] })));
  expect(first.streamingTurnId).toBe('turn-new');
  for (const busy of [true, false]) {
    const previous = stateFromSnapshot(snapshot({ messages: [userMessage('old', 'same')], busy }));
    previous.turns[0].notices = [{ id: 'old-notice', text: 'Old', kind: 'warning' }];
    const next = stateFromSnapshot(snapshot({ messages: [userMessage('new', 'same')], busy: true }), previous);
    expect(next.turns[0].request?.id).toBe('new');
    expect(next.turns[0].notices).toEqual([]);
    expect(next.streamingTurnId).toBe('turn-new');
  }
});

it('resync keeps a rekeyed diff only while its original known request survives', () => {
  const messages = (request: string, owner: string) => [
    userMessage(request, 'same'), assistantMessage(owner, [toolCallPart('recycled', 'edit', {})]),
  ];
  const before = stateFromSnapshot(snapshot({ messages: messages('old', 'first') }));
  before.turns[0].tools[0].diff = 'previous diff';
  const rekeyed = stateFromSnapshot(snapshot({ messages: messages('old', 'second') }), before);
  expect(rekeyed.turns[0].tools[0].diff).toBe('previous diff');
  const replaced = stateFromSnapshot(snapshot({ messages: messages('new', 'second') }), before);
  expect(replaced.turns[0].tools[0].diff).toBeNull();
});

it('bounds array reads linearly for reversed ids, duplicate turn ids and unassigned equal-text prompts', () => {
  for (const mode of ['reversed', 'collision', 'text', 'request']) {
    function readsFor(length: number) {
      const saved = Array.from({ length }, (_, i) =>
        turn(mode === 'collision' ? 'same-id' : 'saved-' + i, 'request-' + i));
      const live = saved.map((item, i) => turn(
        mode === 'reversed' || mode === 'collision' ? item.id : 'live-' + i,
        mode === 'text' ? null : item.request!.id, i + 1,
      )).reverse();
      let reads = 0;
      const turns = new Proxy(live, {
        get(target, property, receiver) {
          reads++;
          return Reflect.get(target, property, receiver);
        },
      });
      const result = mergeLiveTurns([], saved, { turns, streamingTurnId: null });
      expect(result.turns.map((item) => item.steps)).toEqual(
        Array.from({ length }, (_, i) => mode === 'text' ? length - i : i + 1));
      return reads;
    }
    const small = readsFor(256);
    const large = readsFor(2048);
    expect(large, mode).toBeLessThanOrEqual(small * 9);
    expect(large, mode).toBeLessThan(2048 * 15);
  }
});
