import { describe, expect, it } from 'vitest';
import type { MessageDto } from '../contract';
import { mergeLiveTurns, overlayLiveSessionExtras } from '../lib/backgroundSessions';
import { turnCopyText } from '../lib/ledger';
import { timelineTargets, toolChangeTarget, toolPatchChanges } from '../lib/toolChange';
import {
  applyAgentEvent, beginOptimisticTurn, followToolDiff, selectedTool, selectTool, stateFromSessionDetail, stateFromSnapshot,
} from '../lib/workbench';
import {
  assistantMessage, CHILD_SESSION_ID, MESSAGE_ID, MESSAGE_ID_2, NOW, session, SESSION_ID, snapshot, toolCallPart, toolMessage,
  toolResultPart, userMessage,
} from './fixtures';

const firstId = 'a1000000-1111-4111-8111-111111111111';
const secondId = 'a2000000-1111-4111-8111-111111111111';
const request = userMessage('c0000000-1111-4111-8111-111111111111', 'edit');
const again = userMessage('c2000000-1111-4111-8111-111111111111', 'another');
const call = 'same-call';
const patch = (name: string) => `--- a/${name}\n+++ b/${name}\n@@ -1 +1 @@\n-before\n+after\n`;
const change = (message_id: string, result_id: string, file: string, name = 'write') => ({
  message_id, result_id, call_id: call, name, diff: patch(file),
});
function pair(id: string, result: string, file: string): [MessageDto, MessageDto] {
  return [
    assistantMessage(id, [toolCallPart(call, 'write', { path: file })]),
    { ...toolMessage(result, [toolResultPart(call, 'write', 'Wrote ' + file + ' (6 bytes)')]),
      tool_changes: [change(id, result, file)] },
  ];
}
const [a, first] = pair(MESSAGE_ID, firstId, 'first.rs');
const [b, second] = pair(MESSAGE_ID_2, secondId, 'second.rs');

describe('saved tool changes', () => {
  it.each([true, false])('never selects an ambiguous bare ID in the same or a later request (%s)', (same) => {
    const messages = [request, a, first, ...(same ? [] : [again]), b, second];
    const state = stateFromSnapshot(snapshot({ messages }));
    expect(selectedTool(selectTool(state, call))).toBeNull();
  });

  it('restores each authorized edit on its exact assistant and adjacent result only', () => {
    const messages = [request, a, first, b, second];
    const state = stateFromSnapshot(snapshot({ messages }));
    expect(state.turns.flatMap((turn) => turn.tools.map((tool) => [tool.messageId, tool.diff]))).toEqual([
      [a.id, patch('first.rs')], [b.id, patch('second.rs')],
    ]);
    expect(turnCopyText(state.turns[0])).not.toContain('after');
    expect(state.turns[0].tools.map((tool) => tool.output)).toEqual(['Wrote first.rs (6 bytes)', 'Wrote second.rs (6 bytes)']);
    expect(state.turns[0].request).not.toHaveProperty('tool_changes');
  });

  it.each(['write', 'edit', 'apply_patch'])('uses the authorized %s change instead of suggested arguments', (name) => {
    const messages = [
      request, assistantMessage(MESSAGE_ID, [toolCallPart(call, name, { path: 'wrong.rs' })]),
      { ...toolMessage(firstId, [toolResultPart(call, name, 'ok')]),
        tool_changes: [change(MESSAGE_ID, firstId, 'correct.rs', name)] },
    ];
    const state = stateFromSnapshot(snapshot({ messages }));
    const tool = state.turns[0].tools[0];
    expect(tool.diff).toBe(patch('correct.rs'));
    expect(timelineTargets(tool, state.workspacePath).file?.path).toBe('correct.rs');
  });

  it('distinguishes two authorized calls in one pair without relying on array order', () => {
    const assistant = { ...a, parts: [...a.parts, toolCallPart('other', 'edit', {})] };
    const result = { ...first, parts: [...first.parts, toolResultPart('other', 'edit', 'ok')],
      tool_changes: [{ ...change(a.id, first.id, 'second.rs', 'edit'), call_id: 'other' },
        change(a.id, first.id, 'first.rs')] };
    const { turns } = stateFromSnapshot(snapshot({ messages: [request, assistant, result] }));
    expect(turns[0].tools.map((tool) => tool.diff)).toEqual([patch('first.rs'), patch('second.rs')]);
  });

  it('uses hunk counts for header-like source text and preserves empty file adds and deletes', () => {
    const start = assistantMessage(a.id, [toolCallPart(call, 'apply_patch', {})]);
    const end = toolMessage(first.id, [toolResultPart(call, 'apply_patch', 'applied')]);
    const diff = '--- a/a b\n+++ b/a b\n@@ -1,2 +1,2 @@\n common\r\n--- a/fake\n+++ b/fake\n' +
      '\\ No newline at end of file\n--- /dev/null\n+++ b/new\n@@ -0,0 +1 @@\n+x\n--- a/empty\n+++ /dev/null\n';
    const read = (data: string) => {
      const result = { ...end, tool_changes: [{ ...change(a.id, first.id, 'a b', 'apply_patch'), diff: data }] };
      return stateFromSnapshot(snapshot({ messages: [request, start, result] })).turns[0].tools[0];
    };
    const saved = read(diff);
    expect(saved.diff).toBe(diff);
    expect(timelineTargets(saved, '/work/demo')).toEqual({});
    const empty = '--- /dev/null\n+++ b/empty.ts\n';
    expect(read(empty).diff).toBe(empty);
    for (const invalid of [diff.replace('1,2', '1,3'), diff.replace('b/a b', 'b/other'),
      diff.replace('0,0', '1,0'), diff.replace('+x', '?x'), diff + 'text\n', empty + 'unexpected\n']) {
      expect(read(invalid).diff).toBeNull();
    }
  });

  it('rejects ambiguous, failed, truncated, foreign and non-adjacent result identities', () => {
    const normal = change(a.id, first.id, 'first.rs');
    const examples: MessageDto[][] = [
      [a, first, first], [a, a, first], [a, b, first], [first, a],
      [{ ...a, parts: [...a.parts, ...a.parts] }, first],
      [a, { ...first, parts: [...first.parts, ...first.parts] }],
      [a, { ...first, tool_changes: [normal, normal] }],
      [a, { ...first, tool_changes: [{ ...normal, name: 'bash' }] }],
      [a, { ...first, role: 'assistant' }], [{ ...a, role: 'tool' }, first],
      [a, { ...first, session_id: CHILD_SESSION_ID }],
      [a, { ...first, tool_changes: [{ ...normal, message_id: MESSAGE_ID_2 }] }],
      [a, { ...first, tool_changes: [{ ...normal, result_id: secondId }] }],
      [a, { ...first, tool_changes: [{ ...normal, call_id: 'missing' }] }],
      [a, { ...first, parts: [toolResultPart(call, 'write', 'error', true)] }],
      [a, { ...first, parts: [toolResultPart(call, 'write', 'partial', false, true)] }],
    ];
    for (const messages of examples) {
      const state = stateFromSnapshot(snapshot({ messages: [request, ...messages] }));
      expect(state.turns.flatMap((turn) => turn.tools).some((tool) => tool.diff)).toBe(false);
    }
    const messages = [request, a, first];
    for (const options of [{ sessions: [] }, { sessions: [session(), session()] },
      { session: session({ parent_id: CHILD_SESSION_ID }) }, { sessions: [session({ created_at: NOW })] }]) {
      const state = stateFromSnapshot(snapshot({ messages, ...options }));
      expect(state.turns[0].tools[0].diff).toBeNull();
    }
  });

  it('rejects malformed, oversized or protected changes, counting UTF-8 bytes and lines', () => {
    const diffs = ['raw private text', patch('../escaped.rs'), patch('auth.json'), patch('.env'),
      patch('first.rs').trimEnd(), patch('first.rs').replace('after', 'after\0extra'),
      patch('first.rs').replace('after', '🦀'.repeat(262_144)),
      '--- a/f\n+++ b/f\n@@ -0,0 +1,19998 @@\n' + '+line\n'.repeat(19_998)];
    for (const diff of diffs) {
      const row = { ...first, tool_changes: [{ ...change(a.id, first.id, 'first.rs'), diff }] };
      const state = stateFromSnapshot(snapshot({ messages: [request, a, row] }));
      expect(state.turns[0].tools[0].diff).toBeNull();
    }
    for (const call_id of ['x'.repeat(257), 'x\ny', '🦀'.repeat(65)]) {
      const start = assistantMessage(a.id, [toolCallPart(call_id, 'write', {})]);
      const end = { ...toolMessage(first.id, [toolResultPart(call_id, 'write', 'ok')]),
        tool_changes: [{ ...change(a.id, first.id, 'first.rs'), call_id }] };
      const state = stateFromSnapshot(snapshot({ messages: [request, start, end] }));
      expect(state.turns[0].tools[0].diff).toBeNull();
    }
  });

  it('bounds the whole projection by change count and encoded bytes', () => {
    for (const [count, size] of [[129, 10], [9, 945_000]]) {
      const ids = Array.from({ length: count }, (_, index) => 'call-' + index);
      const start = assistantMessage(a.id, ids.map((id) => toolCallPart(id, 'write', {})));
      const end = { ...toolMessage(first.id, ids.map((id) => toolResultPart(id, 'write', 'ok'))),
        tool_changes: ids.map((call_id) => ({ ...change(a.id, first.id, 'first.rs'), call_id,
          diff: patch('first.rs').replace('after', 'x'.repeat(size)) })) };
      const state = stateFromSnapshot(snapshot({ messages: [request, start, end] }));
      expect(state.turns[0].tools.every((tool) => tool.diff === null)).toBe(true);
    }
  });

  it('never reconstructs a withheld edit or patch from arguments while preserving legacy rows', () => {
    const args = { path: 'first.rs', old_string: 'before', new_string: 'after' };
    const commands = [toolCallPart('one', 'edit', args), toolCallPart('two', 'apply_patch', { patch: patch('second.rs') })];
    const start = assistantMessage(a.id, commands);
    const end = toolMessage(first.id, [toolResultPart('one', 'edit', 'Edited first.rs (1 replacement)'),
      toolResultPart('two', 'apply_patch', 'Applied patch to 1 file')]);
    const legacy = stateFromSnapshot(snapshot({ messages: [request, start, end] }));
    expect(toolChangeTarget(legacy.turns[0].tools[0], legacy.workspacePath)?.path).toBe('first.rs');
    expect(toolPatchChanges(legacy.turns[0].tools[1], legacy.workspacePath)).toHaveLength(1);
    const denied = stateFromSnapshot(snapshot({ messages: [request, start, { ...end, tool_changes: [] }] }), legacy);
    for (const tool of denied.turns[0].tools) {
      expect(tool.diff).toBeNull();
      expect(toolChangeTarget(tool, denied.workspacePath)).toBeNull();
      expect(timelineTargets(tool, denied.workspacePath)).toEqual({});
    }
    expect(toolPatchChanges(denied.turns[0].tools[1], denied.workspacePath)).toEqual([]);
  });
});

describe('tool selection and live refresh', () => {
  const messages = [request, a, first, again, b, second];
  const state = stateFromSnapshot(snapshot({ messages }));
  const selected = selectTool(state, call, state.turns[1].tools[0]);
  const complete = {
    type: 'tool_call_completed' as const, session_id: SESSION_ID, message_id: a.id,
    call_id: call, name: 'write', is_error: false, truncated: false, output: 'ok', diff: patch('live.rs'),
  };

  it('reconciles the exact request and result without switching to a sibling or recycled row', () => {
    expect(selectedTool(selected)?.messageId).toBe(b.id);
    expect(selectedTool(stateFromSnapshot(snapshot({ messages }), selected))?.diff).toBe(patch('second.rs'));
    expect(selectedTool(stateFromSnapshot(snapshot({ messages: messages.slice(0, 3) }), selected))).toBeNull();
    expect(selectedTool(stateFromSnapshot(snapshot({ messages: [request, b, second] }), selected))).toBeNull();
    expect(selectedTool(stateFromSnapshot(snapshot({ messages: [again, b, { ...second, id: firstId }] }), selected))).toBeNull();
    expect(selectedTool(stateFromSnapshot(snapshot({ messages, session: session({ created_at: NOW }) }), selected))).toBeNull();
    const replaced = stateFromSnapshot(snapshot({ messages }));
    expect(selectTool(replaced, call, state.turns[1].tools[0])).toBe(replaced);
    expect(selectedTool(selectTool(selected, call, selected.turns[0].tools[0]))?.messageId).toBe(a.id);
  });

  it('restores the primary when switching out of a worker and enforces the most recent policy', () => {
    const worker = session({ id: CHILD_SESSION_ID, parent_id: SESSION_ID });
    const sessions = [session(), worker];
    const previous = { ...selected, sessions };
    const detail = { ...snapshot({ messages, sessions }), session: session() };
    const child = stateFromSessionDetail(previous, {
      ...detail, session: worker, messages: messages.map((row) => ({ ...row, session_id: worker.id })),
    });
    expect(selectedTool(child)).toBeNull();
    expect(child.turns.every((turn) => turn.tools[0].changeChecked && !turn.tools[0].diff)).toBe(true);
    const primary = stateFromSessionDetail(child, detail);
    expect(primary.turns[0].tools[0].diff).toBe(patch('first.rs'));
    expect(primary.turns[1].tools[0].diff).toBe(patch('second.rs'));
    const refreshed = stateFromSessionDetail(primary, {
      ...detail, messages: [request, a, first, again, b, { ...second, tool_changes: [] }],
    });
    expect(refreshed.turns[0].tools[0].diff).toBe(patch('first.rs'));
    expect(refreshed.turns[1].tools[0]).toMatchObject({ changeChecked: true, diff: null });
    const lost = stateFromSessionDetail({ ...primary, sessions: [worker] }, detail);
    expect(lost.turns.every((turn) => turn.tools[0].changeChecked && !turn.tools[0].diff)).toBe(true);
    expect(overlayLiveSessionExtras(child, previous)).toBe(child);
    expect(overlayLiveSessionExtras(primary, { ...previous, workspacePath: 'C:/different' })).toBe(primary);
    expect(overlayLiveSessionExtras(primary, { ...previous, activeSession: session({ created_at: NOW }) })).toBe(primary);
  });

  it('never lends a retained prompt’s live extras to a subsequent reused call or result', () => {
    const live = stateFromSnapshot(snapshot({ messages: [request, a] }));
    Object.assign(live.turns[0].tools[0], { diff: patch('live.rs'), durationMs: 98 });
    const resumed = stateFromSnapshot(snapshot({ messages: [request, b] }), live);
    expect(resumed.turns[0].tools[0]).toMatchObject({ diff: patch('live.rs'), durationMs: 98 });
    for (const row of [a, b, toolMessage(firstId, [toolResultPart(call, 'write', 'ok')])]) {
      const replacement = stateFromSnapshot(snapshot({ messages: [request, again, row] }), live);
      expect(replacement.turns[1].tools[0]).toMatchObject({ diff: null, durationMs: null });
    }
  });

  it('only follows the exact completion from the selected primary, even for identical worker and parent IDs', () => {
    const live = beginOptimisticTurn(stateFromSnapshot(snapshot()), 'edit', NOW);
    const done = applyAgentEvent(live, complete, NOW + 1);
    expect(followToolDiff(done, { ...complete, session_id: CHILD_SESSION_ID })).toBe(done);
    expect(followToolDiff(done, { ...complete, message_id: b.id })).toBe(done);
    expect(followToolDiff(done, { ...complete, diff: patch('wrong.rs') })).toBe(done);
    expect(selectedTool(followToolDiff(done, complete))?.diff).toBe(complete.diff);
  });

  it('rejects a delayed earlier completion without suppressing a fresh use of that call ID', () => {
    const current = [request, a, { ...first, tool_changes: [] }, again];
    const board = stateFromSnapshot(snapshot({ messages: current, busy: true, running_session_id: SESSION_ID }));
    expect(applyAgentEvent(board, complete)).toBe(board);
    const retry = { ...complete, message_id: b.id };
    const done = applyAgentEvent(board, retry);
    expect(selectedTool(followToolDiff(done, retry))?.diff).toBe(complete.diff);
    const justLive = { ...done, turns: done.turns.slice(1) };
    const recovered = mergeLiveTurns(current, board.turns, justLive).turns;
    expect(recovered[0].tools[0].diff).toBeNull();
    expect(recovered[1].tools[0]).toMatchObject({ messageId: b.id, diff: complete.diff });
  });

  it('does not append a duplicate hidden live edit after two reused calls are rekeyed and withheld', () => {
    const current = [request, a, { ...first, tool_changes: [] }, b, { ...second, tool_changes: [] }];
    const board = stateFromSnapshot(snapshot({ messages: current }));
    const hidden = stateFromSnapshot(snapshot({ messages: [request, { ...a, id: 'old-rekeyed' }] }));
    hidden.turns[0].tools[0].diff = complete.diff;
    const [turn] = mergeLiveTurns(current, board.turns, hidden).turns;
    expect(turn.tools.map((tool) => [tool.messageId, tool.diff])).toEqual([[a.id, null], [b.id, null]]);
  });

  it('keeps approved omissions through resync, live events and hidden views without losing timings', () => {
    const live = beginOptimisticTurn(stateFromSnapshot(snapshot()), 'edit', NOW);
    const started = applyAgentEvent(live, {
      type: 'tool_call_started', session_id: SESSION_ID, message_id: a.id,
      call_id: call, name: 'write', arguments: { path: 'live.rs' },
    }, NOW);
    const done = applyAgentEvent(started, complete, NOW + 42);
    const messages = [request, a, { ...first, tool_changes: [] }];
    const fresh = snapshot({ messages, busy: true, running_session_id: SESSION_ID });
    const denied = stateFromSnapshot(fresh, done);
    expect(denied.turns[0].tools[0]).toMatchObject({ diff: null, durationMs: 42, changeChecked: true });
    expect(applyAgentEvent(denied, complete).turns[0].tools[0].diff).toBeNull();
    const approved = stateFromSnapshot(snapshot({ messages: [request, a, first] }), done);
    expect(approved.turns[0].tools[0]).toMatchObject({ diff: patch('first.rs'), durationMs: 42 });
    for (const hidden of [done, approved]) {
      const merged = mergeLiveTurns(messages, stateFromSnapshot(fresh).turns, hidden);
      expect(merged.turns[0].tools).toHaveLength(1);
      expect(merged.turns[0].tools[0]).toMatchObject({ diff: null, durationMs: 42 });
    }
    const overlay = overlayLiveSessionExtras(stateFromSnapshot(snapshot({ messages })), selected);
    expect(selectedTool(overlay)).toBeNull();
  });
});
