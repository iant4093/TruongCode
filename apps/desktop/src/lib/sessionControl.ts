import type { MessageDto } from '../contract';
import { mergeLiveTurns, type MergedLiveTranscript } from './backgroundSessions';
import type { TurnView } from './ledger';
import type { WorkbenchState } from './workbench';

/** The receiver's cache starts at the handoff, unlike a cached chat the user
 * previously viewed. Only the latest matching prompt can own the new stream. */
export function mergeHandoffTurns(
  messages: readonly MessageDto[], history: readonly TurnView[], live: WorkbenchState,
): MergedLiveTranscript {
  const prompt = live.turns[0]?.request?.text;
  let start = history.length;
  for (let index = history.length - 1; index >= 0; index--) {
    if (history[index].request?.text === prompt && !history[index].request?.steered) {
      start = index;
      break;
    }
  }
  const previous = history.slice(0, start).map((turn): TurnView =>
    turn.status === 'streaming' ? { ...turn, status: 'completed' } : turn);
  const incoming = mergeLiveTurns(messages, history.slice(start), live);
  return { ...incoming, turns: [...previous, ...incoming.turns] };
}
