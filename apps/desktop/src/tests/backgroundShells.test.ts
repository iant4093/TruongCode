import { describe, expect, it } from 'vitest';
import { applyAgentEvent, stateFromSessionDetail, stateFromSnapshot } from '../lib/workbench';
import { foregroundShells, sameShellTarget } from '../lib/backgroundShells';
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

  it('offers backgrounding in the palette only for an eligible parent', () => {
    const options = { hints: shortcutHints(false), hasSession: true, busy: true, inspectorOpen: false,
      canPrevious: false, canNext: false, canUnseen: false, canCycleVariant: false, canBackgroundShells: true };
    expect(paletteCommands(options).find((item) => item.id === 'background-shells')?.shortcut).toBe('Ctrl+B');
    for (const blocked of [{ busy: false }, { cancelling: true }, { worker: true }, { canBackgroundShells: false }]) {
      expect(paletteCommands({ ...options, ...blocked }).some((item) => item.id === 'background-shells')).toBe(false);
    }
  });
});
