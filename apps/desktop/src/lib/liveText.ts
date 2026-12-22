import type { ReasoningBlock, TextBlock } from './ledger';

type LiveBlock = TextBlock | ReasoningBlock;

// Only exact reducer appends share a token. The old key is retired so a
// fork from the same immutable snapshot starts an independent run. Keys
// are weak, values retain neither previous blocks nor their text. Reads in
// the renderer never consume or mutate a token.
const runs = new WeakMap<LiveBlock, symbol>();

export function appendLiveText<T extends LiveBlock>(previous: T, delta: string): T {
  const next = { ...previous, text: previous.text + delta };
  const token = runs.get(previous) ?? Symbol();
  runs.delete(previous);
  runs.set(next, token);
  return next;
}

export function liveRun(block: LiveBlock): symbol | undefined {
  return runs.get(block);
}
