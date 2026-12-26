import { describe, expect, it } from 'vitest';
import type { MessageDto } from '../contract';
import { turnCopyText, type ToolStepView } from '../lib/ledger';
import { changeDestinations, turnChanges } from '../lib/turnChanges';
import { applyAgentEvent, beginOptimisticTurn, stateFromSnapshot } from '../lib/workbench';
import {
  assistantMessage, MESSAGE_ID, MESSAGE_ID_2, NOW, SESSION_ID, snapshot, toolCallPart, toolMessage,
  toolResultPart, userMessage,
} from './fixtures';

const first = 'a1000000-1111-4111-8111-111111111111';
const second = 'a2000000-1111-4111-8111-111111111111';
const prompt = 'Update the file';
const request = userMessage('c0000000-1111-4111-8111-111111111111', prompt);
const path = 'src/新版 2/guide café.rs';
const workspace = '/work/demo';
const patch = (file: string) => '--- a/' + file + '\n+++ b/' + file + '\n@@ -1 +1 @@\n-before\n+after\n';
const change = (file = path) => ({ call_id: 'edit-one', name: 'edit', diff: patch(file) });
function pair(message_id: string, result_id: string, ...records: ReturnType<typeof change>[]): MessageDto[] {
  return [
    assistantMessage(message_id, records.map(row => toolCallPart(row.call_id, row.name, { path: 'misleading.rs' }))),
    { ...toolMessage(result_id, records.map(row => toolResultPart(row.call_id, row.name, 'Edited misleading.rs (1 replacement)'))),
      tool_changes: records.map(row => ({ ...row, message_id, result_id })) },
  ];
}
const projected = (...messages: MessageDto[]) => stateFromSnapshot(snapshot({ messages: [request, ...messages] })).turns[0];
const saved = () => projected(...pair(MESSAGE_ID, first, change()));
const summary = (turn = saved()) => turnChanges(turn, workspace, SESSION_ID);
const tool = (props: Partial<ToolStepView> = {}) => ({ ...saved().tools[0], ...props });
const withTools = (...tools: ToolStepView[]) => summary({ ...saved(), tools });

describe('turn edit summary', () => {
  it('counts each verified operation once, groups exact Unicode paths and opens only the latest source', () => {
    const edit = { call_id: 'patch', name: 'apply_patch', diff: patch(path) + patch('app/about.rs') };
    const again = { call_id: 'again', name: 'edit', diff: patch(path).replace('before', 'after').replace('+after', '+new') };
    const turn = projected(...pair(MESSAGE_ID, first, edit), ...pair(MESSAGE_ID_2, second, again));
    const result = summary(turn)!;
    expect(result).toMatchObject({ additions: 3, deletions: 3, repeated: true, partial: false, files: [
      { path, additions: 2, deletions: 2 }, { path: 'app/about.rs', additions: 1, deletions: 1 },
    ] });
    expect(result.files[0].edits.map(row => row.tool)).toEqual(turn.tools);
    expect(turnCopyText(turn)).not.toContain('before');
    const targets = changeDestinations(result, workspace);
    expect(targets.get(result.files[0])).toMatchObject({ source: { path, line: 1 }, review: { path, text: 'new' } });
    expect(targets.get(result.files[1])?.source?.path).toBe('app/about.rs');
  });

  it('reports empty adds, deletes and source that looks like a header without guessing a destination', () => {
    const diff = '--- /dev/null\n+++ b/new.rs\n--- a/gone.rs\n+++ /dev/null\n' +
      '--- a/src/real.rs\n+++ b/src/real.rs\n@@ -1 +1 @@\n--- a/fake.rs\n+++ b/fake.rs\n';
    const result = withTools(tool({ name: 'apply_patch', diff }))!;
    expect(result.files.map(f => [f.path, f.edits[0].kind, f.additions, f.deletions])).toEqual([
      ['new.rs', 'created', 0, 0], ['gone.rs', 'deleted', 0, 0], ['src/real.rs', 'modified', 1, 1],
    ]);
    expect([...changeDestinations(result, workspace).values()].every(row => !row.source && !row.review)).toBe(true);
  });

  it('waits for a completed local turn and respects a subsequent policy omission', () => {
    const live = beginOptimisticTurn(stateFromSnapshot(snapshot()), prompt, NOW);
    const call = { session_id: SESSION_ID, message_id: MESSAGE_ID, call_id: 'edit-one', name: 'edit' };
    const started = applyAgentEvent(live, { type: 'tool_call_started', ...call, arguments: { path: 'wrong.rs' } }, NOW);
    const done = applyAgentEvent(started, {
      type: 'tool_call_completed', ...call, is_error: false, truncated: false, output: 'done', diff: patch(path),
    }, NOW + 10);
    expect(summary(done.turns[0])).toBeNull();
    const complete = applyAgentEvent(done, { type: 'turn_finished', session_id: SESSION_ID, steps: 1, reason: 'completed' });
    expect(summary(complete.turns[0])?.files[0].path).toBe(path);
    const [start, end] = pair(MESSAGE_ID, first, change());
    const denied = stateFromSnapshot(snapshot({ messages: [request, start, { ...end, tool_changes: [] }] }), complete);
    expect(summary(denied.turns[0])).toBeNull();
  });

  it('keeps distinct repeated provider IDs inspectable but refuses ambiguous destinations and replayed pairs', () => {
    const repeated = projected(...pair(MESSAGE_ID, first, change()), ...pair(MESSAGE_ID_2, second, change('second.rs')));
    const result = summary(repeated)!;
    expect(result.files.map(f => f.edits[0].tool.messageId)).toEqual([MESSAGE_ID, MESSAGE_ID_2]);
    expect(changeDestinations(result, workspace).size).toBe(0);
    expect(withTools(tool(), tool())).toBeNull();
    expect(withTools(tool(), tool({ messageId: MESSAGE_ID_2 }))).toBeNull();
    expect(withTools(tool(), tool({ callId: 'other', resultId: second }))).toBeNull();
    expect(withTools(tool(), tool({ callId: 'other', messageId: first, resultId: second }))).toBeNull();
    expect(withTools(tool({ messageId: request.id }))).toBeNull();
    expect(withTools(tool({ resultId: request.id }))).toBeNull();
  });

  it('accepts separate calls in one approved pair and refuses case and normalization aliases', () => {
    const other = (file: string) => ({ ...change(file), call_id: 'edit-two' });
    const read = (file: string) => summary(projected(...pair(MESSAGE_ID, first, change(), other(file))));
    expect(read('other.rs')?.files).toHaveLength(2);
    expect(read(path.normalize('NFD'))).toBeNull();
    expect(read(path.toUpperCase())).toBeNull();
    expect(withTools(tool({ name: 'apply_patch', diff: patch(path) + patch(path) }))).toBeNull();
  });

  it('labels a subset without extrapolating from argument and output hints or offering a stale source', () => {
    for (const props of [
      { diff: null }, { diff: patch(path).trimEnd() }, { diff: patch(path) + 'Binary files differ\n' },
      { status: 'cancelled' as const }, { status: 'error' as const, isError: true },
      { diff: patch('private/.env') }, { diff: patch('../outside.rs') }, { diff: patch(path).replace('+after', '+a\0b') },
      { diff: patch(path).replace('+after', '+a\ufffd') }, { truncated: true }, { status: 'unknown' as const },
      { images: [{ media_type: 'image/png', data: 'AA==' }] }, { changeChecked: undefined }, { resultId: undefined },
    ]) {
      const untrusted = tool({ callId: 'unknown', ...props });
      expect(withTools(untrusted)).toBeNull();
      const result = withTools(tool(), untrusted)!;
      expect(result).toMatchObject({ additions: 1, deletions: 1, repeated: false, partial: true });
      expect(changeDestinations(result, workspace).size).toBe(0);
    }
  });

  it('rejects unrelated tools, non-primary input, unresolved outcomes, withheld and stale diffs', () => {
    for (const props of [
      { status: 'cancelled' as const }, { status: 'error' as const }, { isError: true }, { name: 'bash' },
      { name: 'multiedit' }, { name: 'patch' }, { messageId: 'not-persisted' }, { callId: 'x\ny' },
      { callId: '🎨'.repeat(65) }, { changeChecked: undefined, resultId: undefined, finishedAt: null },
    ]) expect(withTools(tool(props))).toBeNull();
    expect(turnChanges(saved(), '../wrong', SESSION_ID)).toBeNull();
    expect(turnChanges(saved(), workspace, '')).toBeNull();
    expect(summary({ ...saved(), request: null })).toBeNull();
    expect(summary({ ...saved(), status: 'cancelled' })).toBeNull();
    const turn = saved();
    const result = summary(turn)!;
    turn.tools[0].diff = patch('replacement.rs');
    expect(result.files[0].edits[0].current()).toBe(false);
    expect(changeDestinations(result, workspace).size).toBe(0);
  });

  it('observes file, tool, UTF-8 and line limits before presenting totals', () => {
    const many = (offset: number) => Array.from({ length: 101 }, (_, i) => patch((offset + i) + '.rs')).join('');
    expect(withTools(tool({ name: 'apply_patch', diff: many(0) }),
      tool({ name: 'apply_patch', callId: 'next', diff: many(101) }))).toBeNull();
    expect(withTools(...Array.from({ length: 129 }, (_, i) => tool({ callId: 'call' + i })))).toBeNull();
    expect(withTools(tool({ diff: patch(path).replace('+after', '+' + '字'.repeat(350_000)) }))).toBeNull();
    expect(withTools(tool({ diff: '--- /dev/null\n+++ b/a.rs\n@@ -0,0 +1,20000 @@\n' + '+x\n'.repeat(20_000) }))).toBeNull();
  });
});
