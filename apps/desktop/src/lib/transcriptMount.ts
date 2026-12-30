import type { TurnView } from './ledger';

// Small chats cost less in one pass. On a long initial history, mount a
// generous live tail first, then prepend older rows between input frames.
// The boundary is absolute. A new reply never evicts an existing row.
export const MIN_STAGED_TURNS = 192;
const FIRST_FRAME = 32;
const BATCH = 96;

export type TranscriptMount = {
  start: number;
  total: number;
  edge: TurnView;
  first: TurnView;
};

function remaining(turns: readonly TurnView[], start: number): TranscriptMount | null {
  return start > 0 ? { start, total: turns.length, first: turns[0]!, edge: turns[start]! } : null;
}

export function initialMount(turns?: readonly TurnView[]) {
  return turns && turns.length >= MIN_STAGED_TURNS ? remaining(turns, turns.length - FIRST_FRAME) : null;
}

// A fresh replay, rewind, or a command requiring the whole transcript ends
// staging permanently for this display. Ordinary streaming changes the tail.
export function canContinue(mount: TranscriptMount, turns?: readonly TurnView[]): turns is readonly TurnView[] {
  return !!turns && turns.length >= mount.total && turns[0] === mount.first && turns[mount.start] === mount.edge;
}

export function nextMount(mount: TranscriptMount, turns: readonly TurnView[]) {
  return remaining(turns, mount.start - BATCH);
}
