import { expect, it } from 'vitest';
import { enqueuePrompt, MAX_QUEUE_ITEMS, MAX_QUEUE_PROMPT_LENGTH, type EnqueueOptions } from '../lib/followups';
import { promptHits } from '../lib/promptHistory';
import { currentQueueChoice, firstQueueChoice, queueChoices } from '../lib/queueSearch';
import { SESSION_ID, SESSION_ID_2 } from './fixtures';

const owner = { kind: 'chat', sessionId: SESSION_ID, workspace: '/work', createdAt: 10 } as const;
const turn = { workspace_path: owner.workspace, session_id: SESSION_ID, created_at: 10, turn_id: SESSION_ID_2 };
const queued = (text: string, options: EnqueueOptions = {}) => {
  const result = enqueuePrompt({}, SESSION_ID, text, { target: owner, typed: true, ...options });
  if (!result.ok) throw Error(result.reason);
  return result.item;
};

it('matches a late Unicode literal at the full queue and text limits in exact queue order', () => {
  const items = Array.from({ length: MAX_QUEUE_ITEMS }, (_, n) => {
    const tail = n === 17 ? '大通り [A-β] 🏁' : 'not the requested suffix';
    return queued('prefix '.repeat(7500).slice(0, MAX_QUEUE_PROMPT_LENGTH - tail.length) + tail, { id: 'p' + n });
  });
  const rows = queueChoices({ owner, turn, items });
  expect(rows.map(r => r.item)).toEqual(items);
  expect(rows.every(r => r.review)).toBe(true);
  const hits = promptHits(rows.map(r => r.text), '[a-Β]');
  expect(hits).toMatchObject([{ index: 17, match: '[A-β]', after: ' 🏁' }]);
  expect(queueChoices({ owner, turn, items: [...items, queued('extra')] })).toEqual([]);
});

it('excludes credentials, control sequences, commands, unresolved stores and changed targets', () => {
  const plain = queued('Live text', { id: 'live' });
  const restored = { ...queued('Restored text', { id: 'saved' }) };
  const items = [
    queued('Repeated content ' + 'c'.repeat(1000) + ' password=sample'), plain,
    queued('Authorization: fake'), queued('Clear\u202e direction'), queued('Bearer synthetic'),
    { ...restored, id: 'id changed' }, { ...restored, id: 'legacy', recall: undefined },
    queued('Expanded command payload', { typed: undefined, omitRecall: true }),
    queued('Command payload', { overrides: { agent: 'build', model: null, subtask: false } }),
    { ...queued('Wrong project'), target: { ...owner, workspace: '/other' } },
    { ...queued('Wrong creation'), target: { ...owner, createdAt: 9 } },
    { ...queued('Wrong chat'), target: { ...owner, sessionId: SESSION_ID_2 } },
    { ...queued('No original owner'), target: undefined },
    { ...queued('Unconfirmed'), delivery: { attempt: '1'.repeat(32), destination: owner } },
    restored,
  ];
  const rows = queueChoices({ owner, items, turn });
  expect(rows).toEqual([
    { item: plain, text: plain.text, review: true, position: 2 },
    { item: restored, text: restored.text, review: false, position: items.length },
  ]);
});

it('searches only a verified local question and excludes all quote details, even after restore', () => {
  const quote = queued('Why this change?', { quotes: [{
    id: 'q1', role: 'assistant', turnId: 't1', messageId: 'a1', text: 'Hidden quote', comment: 'Hidden comment',
  }] });
  const source = { owner, items: [quote], turn };
  expect(quote.text).toContain('Hidden');
  expect(queueChoices(source).map(r => [r.text, r.review])).toEqual([['Why this change?', false]]);
  expect(queueChoices({ ...source, items: [{ ...quote }] })).toEqual([]);
  expect(queueChoices({ ...source, items: [{ ...quote, quotePreview: undefined }] })).toEqual([]);
});

it('binds the selected item, owner, position and exact eligibility without a replacement action', () => {
  const first = queued('Same text', { id: 'p1' });
  const second = queued('Same text', { id: 'p2' });
  const source = { owner, items: [first, second], turn };
  const row = queueChoices(source)[1];
  expect(currentQueueChoice(source, row)).toBe(true);
  for (const items of [[second, first], [first, { ...second }], [first], [first, second, second],
    [first, second, { ...second }]]) expect(currentQueueChoice({ ...source, items }, row)).toBe(false);
  expect(currentQueueChoice({ ...source, turn: undefined }, row)).toBe(false);
  expect(currentQueueChoice({ ...source, owner: { ...owner, createdAt: 12 } }, row)).toBe(false);
  second.text += ' changed';
  expect(currentQueueChoice(source, row)).toBe(false);
});

it('addresses the actual first ordinary queued prompt only, including a verified restored row', () => {
  const first = queued('First 🧰', { id: 'first' });
  const last = queued('Other', { id: 'last' });
  const quoted = queued('Ordinary question', { quotes: [
    { id: 'q1', role: 'user', text: 'Source', turnId: 't1', messageId: 'a1' },
  ] });
  const source = { owner, items: [first, last], turn };
  const selected = firstQueueChoice(source)!;
  expect(selected.item).toBe(first);
  expect(firstQueueChoice({ owner, items: [{ ...first }, last] })?.position).toBe(1);
  expect(currentQueueChoice({ ...source, items: [last, first] }, selected)).toBe(false);
  for (const blocked of [quoted, queued('password=example'), queued('!ls'), queued('\u200d/rebuild'),
    queued('expanded', { typed: undefined, omitRecall: true }),
    queued('override', { overrides: { agent: 'build', model: null, subtask: false } }),
    { ...first, recall: undefined }, { ...first, text: 'Replacement' },
    { ...first, target: { ...owner, createdAt: 17 } }]) {
    expect(firstQueueChoice({ ...source, items: [blocked, last] })).toBeUndefined();
  }
  for (const blocked of [{ ...first }, { ...last, sending: true as const },
    { ...last, delivery: { attempt: '1'.repeat(32), destination: owner } }]) {
    expect(firstQueueChoice({ ...source, items: [first, blocked] })).toBeUndefined();
  }
  expect(firstQueueChoice({ ...source, items: [] })).toBeUndefined();
});
