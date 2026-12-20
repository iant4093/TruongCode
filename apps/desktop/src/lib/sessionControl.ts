import type { MessageDto } from '../contract';
import { mergeLiveTurns, type MergedLiveTranscript } from './backgroundSessions';
import type { TurnView } from './ledger';
import type { WorkbenchState } from './workbench';

/** The receiver's cache starts at the handoff, unlike a cached chat the user
 * previously viewed. Only use text as a fallback for older hosts. */
export function mergeHandoffTurns(
  messages: readonly MessageDto[], history: readonly TurnView[], live: WorkbenchState,
): MergedLiveTranscript {
  const request = live.turns[0]?.request;
  let start = history.length;
  for (let index = history.length - 1; index >= 0; index--) {
    const saved = history[index].request;
    if (request?.id ? request.id === saved?.id : request && saved?.text === request.text && !saved.steered) {
      start = index;
      break;
    }
  }
  const previous = history.slice(0, start).map((turn): TurnView =>
    turn.status === 'streaming' ? { ...turn, status: 'completed' } : turn);
  const incoming = mergeLiveTurns(messages, history.slice(start), live);
  return { ...incoming, turns: [...previous, ...incoming.turns] };
}
