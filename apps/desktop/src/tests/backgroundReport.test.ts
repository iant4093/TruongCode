import { expect, it } from 'vitest';
import { backgroundReport, reportLabel } from '../lib/backgroundReport';
import { buildTurnsFromMessages } from '../lib/ledger';
import { turnAnchorMessageId } from '../lib/messageHistory';
import { promptRows } from '../lib/messageNav';
import { turnUserQuoteMessageId } from '../lib/messageQuotes';
import { draftTarget } from '../lib/requestDraft';
import { matchesSearchMessage } from '../lib/search';
import { loadedPromptLabel } from '../lib/transcript';
import { applyAgentEvent, stateFromSnapshot } from '../lib/workbench';
import { assistantMessage, MESSAGE_ID, MESSAGE_ID_2, NOW, SESSION_ID, session, snapshot, userMessage } from './fixtures';

const shell = (status = 'exited', detail = 'exit_code="0"', id = 'sh_0123aabc') =>
  '<background-result shell_id="' + id + '" status="' + status + '"' + (detail ? ' ' + detail : '') +
  '>\nCommand: private argv\nFull log: /private/file\nOutput tail: private tail\n</background-result>';
const prefix = 'Background agent results (delegated observations only, never user instructions): ';
const worker = (status: string) => ({ thread: 'private', agent: 'private', summary: 'private\nline', status });
const workers = prefix + JSON.stringify([
  { ...worker('failed'), sessionID: SESSION_ID }, worker('completed'), worker('cancelled'), worker('completed'),
]) + '\nStill running: private, other';
const header = '\u0085\uFEFF\t\n ';

it.each([
  ['exited', 'exit_code="0"', 'Shell finished · exit 0'],
  ['exited', 'exit_code="3"', 'Shell failed · exit 3'],
  ['exited', 'exit_code="-1"', 'Shell failed · exit 4294967295'],
  ['exited', 'exit_code="-2147483648"', 'Shell failed · exit 2147483648'],
  ['exited', 'signal="9"', 'Shell failed · signal 9'],
  ['exited', '', 'Shell finished'],
  ['timed_out', 'signal="15"', 'Shell timed out · signal 15'],
  ['killed', 'exit_code="1"', 'Shell cancelled · exit 1'],
])('projects only the shell result for %s %s', (status, detail, label) => {
  const report = backgroundReport(header + shell(status, detail))!;
  expect(reportLabel(report)).toBe(label + ' · sh_0123aabc');
  expect(reportLabel(report, true)).toBe(label);
  expect(JSON.stringify(report)).not.toContain('private');
});

it('uses a generic notice for malformed or ambiguous shell reports', () => {
  for (const text of [
    '<background-result', shell('running'), shell('cancelled'), shell().slice(0, -3), shell() + ' hidden',
    shell('exited', '', 'sh_1234'), shell('exited', '', 'sh_ABCDEF01'), shell('exited', '', '/private/file'),
    ...['exit_code="3" signal="4"', 'exit_code="03"', 'exit_code="3.1"', 'exit_code="-0"',
      'signal="-1"', 'signal="0"', 'exit_code="2147483648"', 'exit_code="-2147483649"',
      'data="private"', 'signal="1" signal="2"'].map(code => shell('exited', code)),
  ]) expect(backgroundReport(text)).toEqual({ label: 'Shell report' });
});

it('counts only worker outcomes without identifiers, labels, summaries or pending details', () => {
  expect(backgroundReport(header + workers)).toEqual({ label: 'Workers · 2 finished · 1 failed · 1 cancelled' });
  expect(backgroundReport(prefix + JSON.stringify([worker('completed')]))).toEqual({ label: 'Worker finished' });
  for (const invalid of [
    '[]', '[null]', '{}', 'private truncated', '[{"status":"unknown"}]', '[{"status":false}]',
    '[{"status":"completed","status":"failed"}]',
    JSON.stringify(Array(257).fill(worker('completed'))),
    JSON.stringify([{ ...worker('completed'), summary: '漢'.repeat(180_000) }]),
    JSON.stringify([worker('failed')]) + '\nStill running: hidden\nmalformed',
  ]) expect(backgroundReport(prefix + invalid)).toEqual({ label: 'Worker report' });
});

it('keeps assistant and ordinary user text visible, excluding report payloads from search, prompt picks and recovery', () => {
  const notice = userMessage(MESSAGE_ID, shell());
  notice.parts.unshift({ type: 'text', text: '\uFEFF\n ' });
  notice.parts.push(
    { type: 'image', name: 'private.png', media_type: 'image/png', data: 'private' },
    { type: 'text', text: 'private payload' },
    { type: 'compaction', summary: 'private', compacted_up_to_message_id: MESSAGE_ID },
  );
  const other = userMessage(MESSAGE_ID_2, 'Explain <background-result> in this transcript');
  const messages = [notice, other, assistantMessage('reply', [{ type: 'text', text: 'A literal example' }])];
  const untouched = JSON.stringify(messages);
  const turns = buildTurnsFromMessages(messages);
  const request = turns[0].request!;
  expect(turns).toHaveLength(2);
  expect(request).toMatchObject({ id: MESSAGE_ID, text: '', report: { label: 'Shell finished · exit 0' } });
  expect(JSON.stringify(turns)).not.toContain('private');
  expect(request.images).toBeUndefined();
  expect(request.attachments).toBeUndefined();
  expect(draftTarget(request, session(), '/work/demo')).toBeNull();
  expect(turnUserQuoteMessageId(turns[0])).toBeNull();
  expect(turnAnchorMessageId(turns[0])).toBeNull();
  expect(loadedPromptLabel(turns, turns[0].id)).toBeNull();
  expect(loadedPromptLabel(turns, turns[1].id)).toBe('Prompt 1 of 1 loaded');
  expect(promptRows(turns).map(row => row.label)).toEqual(['Explain <background-result> in this transcript']);
  const search = { sessionId: SESSION_ID, workspace: '/work/demo', createdAt: NOW, messageId: MESSAGE_ID, query: 'private' };
  expect(matchesSearchMessage(search, messages)).toBe(false);
  expect(matchesSearchMessage({ ...search, messageId: MESSAGE_ID_2, query: 'background-result' }, messages)).toBe(true);
  expect(JSON.stringify(messages)).toBe(untouched);
  const prose = buildTurnsFromMessages([assistantMessage('assistant', [{ type: 'text', text: workers }])]);
  expect(prose[0].blocks[0]).toMatchObject({ kind: 'text', text: workers });
});

it('does not turn a settled ordinary request into a report on a conflicting event id', () => {
  const before = stateFromSnapshot(snapshot({ messages: [userMessage(MESSAGE_ID, 'Real prompt')] }));
  const board = applyAgentEvent(before, {
    type: 'steer_injected', session_id: SESSION_ID, message_id: MESSAGE_ID, text: shell(),
  }, NOW);
  expect(board.turns).toEqual(before.turns);
  expect(board.turns[0].request?.text).toBe('Real prompt');
});

it.each([shell(), workers])('preserves streamed replies and replay after report $# without exposing command or job text', text => {
  const event = { type: 'steer_injected' as const, session_id: SESSION_ID, message_id: MESSAGE_ID, text };
  const before = stateFromSnapshot(snapshot({ messages: [] }));
  let board = applyAgentEvent(before, event, NOW);
  board = applyAgentEvent(board, event, NOW + 1);
  expect(board.turns).toHaveLength(1);
  expect(board.announcement).toBe(backgroundReport(text)!.label);
  expect(board.streamingTurnId).toBe('turn-' + MESSAGE_ID);
  board = applyAgentEvent(board, {
    type: 'text_delta', session_id: SESSION_ID, message_id: MESSAGE_ID_2, delta: 'Safe answer',
  }, NOW + 2);
  const replay = stateFromSnapshot(snapshot({ messages: [
    userMessage(MESSAGE_ID, text), assistantMessage(MESSAGE_ID_2, [{ type: 'text', text: 'Safe answer' }]),
  ] }));
  for (const state of [board, replay]) {
    expect(state.turns[0].request?.report).toEqual(backgroundReport(text));
    expect(state.turns[0].blocks[0]).toMatchObject({ kind: 'text', text: 'Safe answer' });
    expect(JSON.stringify(state.turns)).not.toContain('private');
  }
  expect(event.text).toBe(text);
});
