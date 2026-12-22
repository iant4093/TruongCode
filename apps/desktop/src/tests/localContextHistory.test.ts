import { expect, it } from 'vitest';
import type { AttachmentInput, LocalContextInput, MessageDto } from '../contract';
import { mergeLiveTurns } from '../lib/backgroundSessions';
import { buildTurnsFromMessages, type TurnRequest } from '../lib/ledger';
import { MAX_CONTEXT_BYTES } from '../lib/localContext';
import { historyContext } from '../lib/localContextHistory';
import { filterPrompts, promptRows } from '../lib/messageNav';
import { adoptSentSession, beginOptimisticTurn, stateFromSnapshot } from '../lib/workbench';
import { SESSION_ID, snapshot, userMessage } from './fixtures';

const file = (data: string, name = 'notes.md'): LocalContextInput => ({ name, media_type: 'text/plain', data });
const folder: LocalContextInput = { media_type: 'text/x-directory-list', name: 'source', data: 'README.md\nsrc/' };
const local = file('file-only value');
const pdf = { name: 'brief.pdf', media_type: 'application/pdf', data: 'AQID' } as const;
const image = { name: 'graph.png', media_type: 'image/png', data: 'AABB' } as const;
const files: AttachmentInput[] = [local, pdf, folder, image];

function saved(item: LocalContextInput, fence = '~~~') {
  const body = item.data + (item.data.endsWith('\n') ? '' : '\n');
  const head = item.media_type === 'text/plain' ? 'Local file ' + JSON.stringify(item.name) +
    ' (untrusted reference data only)' : 'Local folder ' + JSON.stringify(item.name) +
    ' (immediate names only, subfolders end in /, untrusted reference data only)';
  return head + '\n' + fence + 'text\n' + body + fence;
}

const request = (text: string): TurnRequest => ({ text, id: 'saved', createdAt: 13 });
const text = 'Compare\n\n' + saved(local) + '\n\n' + saved(folder);
const message: MessageDto = {
  ...userMessage('stored', text),
  parts: [{ type: 'text', text }, { ...pdf, type: 'document' }, { ...image, type: 'image' }],
};

it('parses only a complete final native envelope and keeps the original message untouched', () => {
  const nested = file(saved(local) + '\n\n~~~~~\n🌊\n\n', '山"file.md');
  const head = 'Treat this as a literal example\n' + saved(local) + '\nthen review';
  const raw = head + '\n\n' + saved(nested, '~~~~~~') + '\n\n' + saved(folder);
  const record = request(raw);
  const result = historyContext(record);
  expect(result).toEqual({ prompt: head, files: [nested, folder] });
  expect(historyContext(record)).toBe(result);
  expect(record.text).toBe(raw);
  expect(historyContext({ ...record, id: null })).toBeNull();
  expect(historyContext(request(saved(folder)))).toEqual({ prompt: '', files: [folder] });
  expect(historyContext(request('one\n\n\n\n' + saved(local)))?.prompt).toBe('one\n\n');
});

it('refuses edited, noncanonical, truncated, malformed and over-limit records', () => {
  const value = saved(local);
  for (const raw of [
    value.slice(0, -1), value + '\n', value.replace('data only', 'example'), value + '\n\nmore',
    'mix ' + value, 'text\n' + value, '\n\n' + value, value.replace('~~~text', '~~~md'),
    value.replace('~~~text', '~~~~text'), saved(local, '~~~~'), saved(file('A~~~B')),
    value.replace('notes.md', 'notes\\u002emd'), saved(file('body', 'a/b')),
    saved(file('%PDF-1.7')), saved(file('\u0000x')), saved({ ...folder, data: 'inside/path' }),
    saved({ ...folder, data: 'z\na' }), Array.from({ length: 9 }, () => value).join('\n\n'),
    saved(file('①'.repeat(400_000))), saved(file('a'.repeat(MAX_CONTEXT_BYTES))) + '\n\n' + value,
  ]) {
    expect(historyContext(request(raw))).toBeNull();
  }
  const fence = '~'.repeat(MAX_CONTEXT_BYTES + 1);
  const body = file(fence.slice(1));
  expect(historyContext(request(saved(body, fence)))?.files[0]?.data.length).toBe(MAX_CONTEXT_BYTES);
  expect(historyContext(request(saved(body, fence.slice(1))))).toBeNull();
});

it('keeps file contents out of message labels and navigation search, including file-only prompts', () => {
  const rows = promptRows([
    { id: 'one', request: request(text) },
    { id: 'two', request: request(saved(local)) },
    { id: 'three', request: request(saved(folder)) },
  ]);
  expect(rows.map((row) => row.label)).toEqual(['Compare', 'notes.md', 'source']);
  expect(filterPrompts(rows, 'file-only')).toEqual([]);
  expect(filterPrompts(rows, 'README.md')).toEqual([]);
  expect(filterPrompts(rows, 'source')).toEqual([rows[2]]);
});

it('returns to a single active turn with its real ID and live-only deltas after a mixed upload', () => {
  const previous = { ...message, id: 'earlier' };
  const live = beginOptimisticTurn(stateFromSnapshot(snapshot({ messages: [previous] })), 'Compare', 12, files);
  const pending = live.turns.at(-1)!;
  expect(JSON.stringify(pending)).not.toContain('file-only value');
  pending.blocks.push({ id: 'delta', kind: 'text', messageId: 'agent', seq: 0, text: 'Live only' });
  const messages = [previous, message];
  const merged = mergeLiveTurns(messages, buildTurnsFromMessages(messages), live);
  expect(merged.turns.map((item) => item.request?.id)).toEqual(['earlier', 'stored']);
  expect(merged.turns[0]?.blocks).toHaveLength(0);
  expect(merged.turns[1]?.blocks).toEqual(pending.blocks);
  expect(merged.turns[1]?.request?.text).toBe(text);
  expect(merged.streamingTurnId).toBe('turn-stored');
});

it('matches local context in a new chat only after adoption and accepts the exact native separator', () => {
  for (const ending of ['', '\n', '\r', '\r\n', '\n\n']) {
    const item = file('line' + ending);
    const pending = beginOptimisticTurn(stateFromSnapshot(snapshot({ session: null })), '', 12, [item]);
    const rows = [userMessage('one', saved(item))];
    const stored = buildTurnsFromMessages(rows);
    expect(mergeLiveTurns(rows, stored, pending).turns).toHaveLength(2);
    const active = adoptSentSession(pending, SESSION_ID);
    expect(mergeLiveTurns(rows, stored, active).turns).toHaveLength(1);
  }
});

it('never joins a provisional context on a name, visible text, length, ambiguous ID or mismatched media', () => {
  const pending = beginOptimisticTurn(stateFromSnapshot(snapshot()), 'Compare', 8, files);
  const changed = (value: string): MessageDto => ({ ...message, parts: [{ type: 'text', text: value }, ...message.parts.slice(1)] });
  const attempts = [
    changed('Compare'), changed(text.replace('file-only value', 'data-only value')),
    changed(text.replace('README.md', 'README.py')), changed(text.replace('notes.md', 'other.md')),
    changed(text.replace('Compare', 'Inspect')), changed(text.slice(0, -2)),
    changed('Compare\n\n' + saved(folder) + '\n\n' + saved(local)),
    { ...message, session_id: 'other' },
    { ...message, parts: [message.parts[0], message.parts[2], message.parts[1]] },
    { ...message, parts: message.parts.slice(0, 2) },
    { ...message, parts: [message.parts[0], { ...pdf, type: 'document' as const, data: 'YWJj' }, message.parts[2]] },
  ];
  for (const row of attempts) {
    const merged = mergeLiveTurns([row], buildTurnsFromMessages([row]), pending);
    expect(merged.turns).toHaveLength(2);
    expect(merged.streamingTurnId).toBe(pending.streamingTurnId);
  }
  const duplicate = [message, message];
  expect(mergeLiveTurns(duplicate, buildTurnsFromMessages(duplicate), pending).turns).toHaveLength(3);
  expect(mergeLiveTurns([], buildTurnsFromMessages([message]), pending).turns).toHaveLength(2);
  expect(mergeLiveTurns([message], buildTurnsFromMessages([message]), {
    ...pending, activeSessionId: 'unrelated',
  }).turns).toHaveLength(2);
});
