import { describe, expect, it } from 'vitest';
import type { MessageDto } from '../contract';
import { stateFromSnapshot } from '../lib/workbench';
import { PAGE_ROWS, reviewEdit, reviewTurn } from '../lib/reviewTurn';
import {
  assistantMessage, MESSAGE_ID, MESSAGE_ID_2, SESSION_ID, SESSION_ID_2, snapshot, toolCallPart, toolMessage,
  toolResultPart, userMessage,
} from './fixtures';

const workspace = '/work/app';
const first = 'a1000000-1111-4111-8111-111111111111';
const second = 'a2000000-1111-4111-8111-111111111111';
const request = userMessage('c0000000-1111-4111-8111-111111111111', 'Change it');
const next = 'd0000000-1111-4111-8111-111111111111';
const report = userMessage(next, '<background-result shell_id="sh_12345678" status="exited">\ntest\n</background-result>');
const path = 'src/資料 1.txt';
const diff = (file: string, text: string) => '--- a/' + file + '\n+++ b/' + file + '\n@@ -1 +1 @@\n-before\n+' + text + '\n';
function pair(message_id: string, result_id: string, patch: string): MessageDto[] {
  const call_id = 'patch-' + result_id;
  const name = 'apply_patch';
  return [
    assistantMessage(message_id, [toolCallPart(call_id, name, { path: 'elsewhere', content: 'ignore' })]),
    { ...toolMessage(result_id, [toolResultPart(call_id, name, 'irrelevant')]),
      tool_changes: [{ call_id, message_id, result_id, name, diff: patch }] },
  ];
}
const one = pair(MESSAGE_ID, first, diff(path, 'first') + diff('z.txt', 'also'));
const two = pair(MESSAGE_ID_2, second, diff(path, 'second'));
const ledger = (...messages: MessageDto[]) => stateFromSnapshot(snapshot({ messages })).turns;
const review = (...rows: MessageDto[]) => reviewTurn(ledger(...rows), workspace, SESSION_ID);

describe('Review last turn', () => {
  it('requires a real latest prompt and does not fall back from a later prompt with no edits', () => {
    expect(review(...one)).toBeNull();
    expect(review(report, ...two)).toBeNull();
    expect(review(request, ...one, userMessage(next, 'Next'))).toBeNull();
    expect(review(request, ...one, userMessage(next, 'Next'), ...two)?.files.map(row => row.path)).toEqual([path]);
  });

  it('keeps synthetic reports within a turn and offers the original operations newest first per file', () => {
    const summary = review(request, ...one, report, ...two)!;
    expect(summary).toMatchObject({ repeated: true, partial: false });
    expect(summary.files.map(row => row.path)).toEqual([path, 'z.txt']);
    const texts = summary.files.flatMap(row => row.edits.map(edit =>
      reviewEdit(edit, workspace)?.pages[0].hunk.lines[1].text));
    expect(texts).toEqual(['second', 'first', 'also']);
  });

  it('requires the exact saved owner, visible name and paired result, never live hints', () => {
    const rows = ledger(request, ...one);
    expect(reviewTurn(rows, workspace, SESSION_ID_2)).toBeNull();
    expect(review(request, ...one, request)).toBeNull();
    expect(review(request, ...one, { ...report, session_id: SESSION_ID_2 })).toBeNull();
    const summary = reviewTurn(rows, workspace, SESSION_ID)!;
    const tool = rows[0].tools[0];
    tool.changeChecked = undefined;
    tool.resultId = undefined;
    tool.finishedAt = 42;
    expect(reviewTurn(rows, workspace, SESSION_ID)).toBeNull();
    expect(reviewEdit(summary.files[0].edits[0], workspace)).toBeNull();
    const partial = review(request, ...one, ...pair(MESSAGE_ID_2, second, diff('../foreign.txt', 'deny')))!;
    expect(partial.partial).toBe(true);
    expect(partial.files).toHaveLength(2);
  });

  it('bounds very large hunks, preserving line numbers and source sequence', () => {
    const count = PAGE_ROWS * 2 + 3;
    const lines = Array.from({ length: count }, (_, index) => '+' + index).join('\n');
    const patch = '--- /dev/null\n+++ b/large.ts\n@@ -0,0 +1,' + count + ' @@\n' + lines + '\n';
    const summary = review(request, ...pair(MESSAGE_ID, first, patch))!;
    const pages = reviewEdit(summary.files[0].edits[0], workspace)!.pages;
    expect(pages.map(row => row.hunk.lines.length)).toEqual([PAGE_ROWS, PAGE_ROWS, 3]);
    expect(pages.at(-1)?.label).toContain('rows ' + (count - 2) + '–' + count + ' of ' + count);
    expect(pages.at(-1)?.hunk.lines.at(-1)).toMatchObject({ text: String(count - 1), newLine: count });
    expect(pages.every(row => row.numbered)).toBe(true);
  });
});
