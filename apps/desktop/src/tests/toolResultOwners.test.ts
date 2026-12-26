import type { MessageDto } from '../contract';
import { expect, it } from 'vitest';
import { buildTurnsFromMessages, collectToolExtras, visibleToolRows } from '../lib/ledger';
import { stateFromSnapshot } from '../lib/workbench';
import {
  SESSION_ID_2, assistantMessage, snapshot, textPart, toolCallPart, toolMessage, toolResultPart, userMessage,
} from './fixtures';

const user = userMessage('u', 'Look here');
const read = assistantMessage('a', [toolCallPart('call', 'read', { path: 'real.rs' })]);
const done = toolMessage('result', [toolResultPart('call', 'read', 'got it')]);
const another = assistantMessage('new', [toolCallPart('other', 'glob', { pattern: '*' })]);

it('cannot promote a hidden plan call into a visible command with a different tool name', () => {
  const hidden = assistantMessage('plan', [toolCallPart('call', ' TODOwrite ', { secret: 'raw' })]);
  const wrong = toolMessage('r', [toolResultPart('call', 'bash', 'sensitive output')]);
  const [turn] = buildTurnsFromMessages([user, hidden, wrong]);
  expect(visibleToolRows(turn.tools)).toHaveLength(0);
  expect(turn.tools[0]).toMatchObject({ name: ' TODOwrite ', arguments: null, output: '', images: [] });
  expect(JSON.stringify(turn)).not.toContain('sensitive output');
});

it.each<[string, MessageDto[]]>([
  ['other name', [toolMessage('r', [toolResultPart('call', 'edit', 'false')])]],
  ['another owner', [{ ...done, session_id: SESSION_ID_2 }]],
  ['next batch', [another, done]],
  ['new answer', [assistantMessage('text', [textPart('reply')]), done]],
  ['new answer with a trailing result', [assistantMessage('text', [textPart('reply'), ...done.parts])]],
  ['empty user row', [{ ...user, id: 'empty', parts: [] }, done]],
  ['foreign result row', [{ ...done, id: 'other', session_id: SESSION_ID_2 }, done]],
  ['system marker', [{ ...assistantMessage('marker', []), role: 'system' as const }, done]],
])('does not fill a lost result from %s', (_reason, rest) => {
  const messages = [user, read, ...rest];
  const [turn] = stateFromSnapshot(snapshot({ messages })).turns;
  expect(turn.tools[0]).toMatchObject({ status: 'unknown', name: 'read', arguments: {path: 'real.rs'}, output: '' });
  expect(turn.tools[0].resultId).toBeUndefined();
  expect(turn.tools.filter(tool => tool.callId === 'call')).toHaveLength(1);
});

it('keeps each earlier result unchanged even across a later duplicate in an unrelated batch', () => {
  const later = toolMessage('late', [toolResultPart('call', 'read', 'late')]);
  const [turn] = buildTurnsFromMessages([user, read, done, another, later]);
  expect(turn.tools).toHaveLength(2);
  expect(turn.tools[0]).toMatchObject({name: 'read', resultId: 'result', output: 'got it'});
});

it('supports legacy inline and result-only user rows with their real result identity', () => {
  for (const history of [
    [user, read, { ...done, role: 'user' as const }],
    [user, read, { ...done, role: 'assistant' as const }],
    [user, assistantMessage('a', [...read.parts, ...done.parts])],
  ]) {
    const [turn] = buildTurnsFromMessages(history);
    expect(turn.tools).toHaveLength(1);
    expect(turn.tools[0]).toMatchObject({
      messageId: 'a', resultId: history.at(-1)?.id, output: 'got it', status: 'completed',
    });
  }
});

it('does not give an orphan result the tool metadata of a removed call', () => {
  const old = buildTurnsFromMessages([user, read]);
  Object.assign(old[0].tools[0], { diff: 'old patch', durationMs: 5 });
  const [turn] = buildTurnsFromMessages([user, done], collectToolExtras(old));
  expect(turn.tools).toHaveLength(1);
  expect(turn.tools[0]).toMatchObject({
    messageId: null, resultId: 'result', name: 'read', arguments: null, output: 'got it',
    durationMs: null, diff: null,
  });
});

it('keeps a leading legacy result with the preceding owner and opens a fresh batch for the next call', () => {
  const [turn] = buildTurnsFromMessages([user, read,
    assistantMessage('again', [...done.parts, toolCallPart('call', 'read', {path:'other.rs'})]),
    toolMessage('last', [toolResultPart('call', 'read', 'new')]),
  ]);
  expect(turn.tools.map(tool => [tool.messageId, tool.resultId, tool.output])).toEqual([
    ['a', 'again', 'got it'], ['again', 'last', 'new'],
  ]);
});

it('settles only a leading result before a fresh prompt on the same legacy user row', () => {
  const start = { ...userMessage('next', 'Next'), parts: [...done.parts, textPart('Next')] };
  const [before, after] = buildTurnsFromMessages([user, read, start]);
  expect(before.tools[0]).toMatchObject({ messageId: 'a', resultId: 'next', output: 'got it' });
  expect(after.request?.text).toBe('Next');
  expect(after.tools).toEqual([]);
  const [first] = buildTurnsFromMessages([user, read, { ...start, parts: [textPart('Next'), ...done.parts] }]);
  expect(first.tools[0].resultId).toBeUndefined();
  expect(first.tools[0].output).toBe('');
});

it('keeps the first exact result instead of letting a later duplicate change history', () => {
  const duplicate = toolMessage('duplicate', [toolResultPart('call', 'read', 'unrelated', true)]);
  const [turn] = buildTurnsFromMessages([user, read, done, duplicate]);
  expect(turn.tools).toHaveLength(1);
  expect(turn.tools[0]).toMatchObject({ resultId: 'result', output: 'got it', status: 'completed', isError: false });
});
