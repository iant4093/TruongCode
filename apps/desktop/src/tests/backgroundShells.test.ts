import { describe, expect, it } from 'vitest';
import { applyAgentEvent, stateFromSessionDetail, stateFromSnapshot } from '../lib/workbench';
import {
  backgroundShortcut, foregroundShells, movedShells, pendingShells, sameShellTarget, shellMove, shellSteps,
} from '../lib/backgroundShells';
import { effectiveKeymap } from '../lib/keymap';
import { paletteCommands } from '../lib/palette';
import { shortcutHints } from '../lib/view';
import {
  assistantMessage, toolCallPart, toolMessage, toolResultPart, userMessage, snapshot, session,
  SESSION_ID, SESSION_ID_2, MESSAGE_ID, MESSAGE_ID_2,
} from './fixtures';

const messages = [
  userMessage('prompt', 'work'),
  assistantMessage(MESSAGE_ID, [toolCallPart('0', 'bash', { command: 'one' })]),
  toolMessage('result', [toolResultPart('0', 'bash', 'first output')]),
  assistantMessage(MESSAGE_ID_2, [toolCallPart('0', 'bash', { command: 'two' })]),
];
const active = () => snapshot({
  messages, busy: true, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID],
  foreground_shells: [[MESSAGE_ID_2, '0']],
});
const target = { sessionId: SESSION_ID, workspace: '/work/demo', messageId: MESSAGE_ID_2, callIds: ['0'] };

describe('Session-scoped shell controls', () => {
  it('restores a running shell without conflating a reused provider call ID with a previous result', () => {
    const board = stateFromSnapshot(active());
    expect(foregroundShells(board)).toEqual(target);
    expect(board.turns[0].tools.map((tool) => [tool.status, tool.output]))
      .toEqual([['completed', 'first output'], ['running', '']]);
    expect(foregroundShells(stateFromSessionDetail(board, { ...active(), session: session() }))).toEqual(target);
    const fresh = stateFromSnapshot({ ...active(), foreground_shells: [] }, board);
    expect(foregroundShells(fresh)).toBeNull();
    expect(foregroundShells({ ...board, cancelling: true })).toBeNull();
    expect(foregroundShells({ ...board, activeSessionId: SESSION_ID_2 })).toBeNull();
    expect(foregroundShells({ ...board, activeSession: session({ parent_id: SESSION_ID_2 }) })).toBeNull();
    expect(sameShellTarget(target, { ...target, messageId: MESSAGE_ID })).toBe(false);
    expect(sameShellTarget(target, { ...target, sessionId: SESSION_ID_2 })).toBe(false);
    expect(sameShellTarget(target, { ...target, workspace: '/elsewhere' })).toBe(false);
  });

  it('routes live progress and completion to the latest matching message', () => {
    const board = stateFromSnapshot({ ...active(), messages: messages.slice(0, 3) });
    const common = { session_id: SESSION_ID, call_id: '0', message_id: MESSAGE_ID_2, name: 'bash' };
    const started = applyAgentEvent(board, { type: 'tool_call_started', ...common, arguments: { command: 'two' } });
    expect(foregroundShells(started)).toBeNull();
    const running = applyAgentEvent(started, { type: 'tool_call_progress', session_id: SESSION_ID, call_id: '0', delta: 'Running in foreground' });
    expect(foregroundShells(running)).toEqual(target);
    const done = applyAgentEvent(running, { type: 'tool_call_completed', ...common,
      output: 'second output', is_error: false, truncated: false });
    expect(foregroundShells(done)).toBeNull();
    expect(done.turns[0].tools.map((tool) => tool.output)).toEqual(['first output', 'second output']);
  });

  it('uses post-approval launch time and carries it across an exact foreground snapshot only', () => {
    const initial = stateFromSnapshot({ ...active(), messages: messages.slice(0, 3) });
    const start = applyAgentEvent(initial, {
      type: 'tool_call_started', session_id: SESSION_ID, call_id: '0', message_id: MESSAGE_ID_2,
      name: 'bash', arguments: { command: 'two' },
    }, 100);
    const launch = { type: 'tool_call_progress', session_id: SESSION_ID, call_id: '0', delta: 'Running in foreground' } as const;
    const time = (board: typeof initial) => shellMove(shellSteps(board), SESSION_ID, board.workspacePath, 'tab')?.launchedAt;
    expect(time(start)).toBeUndefined();
    expect(time(applyAgentEvent(start, { ...launch, delta: 'Running in foreground?' }, 200))).toBeUndefined();
    const running = applyAgentEvent(start, launch, 8800);
    expect(time(running)).toBe(8800);
    expect(time(applyAgentEvent(running, launch, 9000))).toBe(8800);
    expect(time(stateFromSnapshot(active(), running))).toBe(8800);
    expect(time(stateFromSnapshot({ ...active(), foreground_shells: [] }, running))).toBeUndefined();
    expect(time(stateFromSnapshot(active()))).toBeNull();
    expect(time({ ...running, runningSessionIds: [SESSION_ID_2] })).toBeUndefined();
    expect(time({ ...running, permissions: [{ id: 'approval', session_id: SESSION_ID, action: 'shell', target: 'x' }] }))
      .toBeUndefined();
  });

  it('intersects overlapping live sets, ignores new siblings and binds opaque IDs to the original display', () => {
    const board = stateFromSnapshot(active());
    const shell = shellSteps(board)!.at(-1)!;
    const commands = (ids: string[], owner = 'a', transferred?: typeof target) => shellMove(
      ids.map((callId, index) => ({ ...shell, callId, foregroundAt: 10 * (index + 1) })),
      SESSION_ID, board.workspacePath, owner, transferred,
    );
    const opaque = 'a : #"12/名';
    const prior = commands(['0', opaque])!;
    const live = commands([opaque, '2'])!;
    expect(prior.launchedAt).toBe(20);
    expect(pendingShells(prior, live)).toEqual({ ...target, callIds: [opaque] });
    expect(pendingShells(prior, commands(['A : #"12/名', '2']))).toBeNull();
    expect(pendingShells(prior, commands([opaque], 'b'))).toBeNull();
    expect(pendingShells(prior, commands(['0', opaque], 'returned-a'))).toBeNull();
    expect(pendingShells(prior, null)).toBeNull();
    expect(pendingShells(prior, { ...live, target: { ...live.target, workspace: '/other' } })).toBeNull();
    expect(pendingShells(prior, { ...live, target: { ...live.target, messageId: MESSAGE_ID } })).toBeNull();
    expect(commands([opaque, opaque])).toBeNull();
    expect(commands([''])).toBeNull();
    expect(commands(['名'.repeat(341) + 'a'])).not.toBeNull();
    expect(commands(['名'.repeat(342)])).toBeNull();
    expect(commands(Array.from({ length: 257 }, (_, i) => String(i)))).toBeNull();
    const receipt = movedShells(prior.target);
    expect(commands([opaque, '2'], 'a', receipt)?.target.callIds).toEqual(['2']);
    expect(commands([opaque, '2'], 'a', movedShells(live.target, receipt))).toBeNull();
    expect(commands([opaque, '2'], 'a', { ...receipt, messageId: MESSAGE_ID })?.target.callIds)
      .toEqual([opaque, '2']);
  });

  it('does not advertise a remapped Ctrl+B or the start of a sequence', () => {
    expect(backgroundShortcut(effectiveKeymap({}, true), false)).toBe(true);
    expect(backgroundShortcut(effectiveKeymap({}, false), false)).toBe(true);
    expect(backgroundShortcut(effectiveKeymap({ toggleHome: ['Ctrl+B'] }, true), true)).toBe(false);
    const keys = effectiveKeymap({ toggleHome: [], toggleFiles: ['Mod+B'] }, false);
    expect(keys.byChord['Mod+B']).toBe('toggleFiles');
    expect(backgroundShortcut(keys, true)).toBe(false);
    const sequence = effectiveKeymap({ toggleHome: [], toggleFiles: ['Mod+B Mod+K'] }, false);
    expect(sequence.byChord['Mod+B Mod+K']).toBe('toggleFiles');
    expect(backgroundShortcut(sequence, true)).toBe(false);
  });

  it('offers backgrounding in the palette only for an eligible parent', () => {
    const options = { hints: shortcutHints(false), hasSession: true, busy: true, inspectorOpen: false,
      canPrevious: false, canNext: false, canUnseen: false, canCycleVariant: false, canBackgroundShells: true };
    expect(paletteCommands(options).find((item) => item.id === 'background-shells')?.shortcut).toBe('Ctrl+B');
    expect(paletteCommands({ ...options, backgroundShortcut: false })
      .find((item) => item.id === 'background-shells')?.shortcut).toBeUndefined();
    for (const blocked of [{ busy: false }, { cancelling: true }, { worker: true }, { canBackgroundShells: false }]) {
      expect(paletteCommands({ ...options, ...blocked }).some((item) => item.id === 'background-shells')).toBe(false);
    }
  });
});
