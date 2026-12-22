import { stepFindIndex, type FindRange } from './find';
import type { LiteralScanner } from './textSearch';

// One page of small words may yield thousands of hits, a full file a million.
// Store only UTF-16 offsets in blocks. The viewer renders one mark at a time.
const BLOCK = 1024;

export function attachmentMatches(scan: LiteralScanner, query: string) {
  const blocks: Uint32Array[] = [];
  let count = 0;
  scan(query, (start, end) => {
    const i = count++ % BLOCK;
    if (!i) blocks.push(new Uint32Array(2 * BLOCK));
    const block = blocks[blocks.length - 1];
    block[2 * i] = start;
    block[2 * i + 1] = end;
  });

  function at(index: number): FindRange | null {
    if (index < 0 || index >= count) return null;
    const block = blocks[Math.floor(index / BLOCK)];
    const pos = (index % BLOCK) * 2;
    return { start: block[pos], end: block[pos + 1] };
  }

  // After manually paging, step from the visible page in either direction.
  function step(current: number | null, direction: 1 | -1, start: number, end: number) {
    if (current !== null || !count) return stepFindIndex(current ?? 0, count, direction);
    const offset = direction === 1 ? start : end;
    let low = 0;
    let high = count;
    while (low < high) {
      const mid = (low + high) >>> 1;
      if (at(mid)!.start < offset) low = mid + 1;
      else high = mid;
    }
    return (low + (direction === 1 ? 0 : count - 1)) % count;
  }
  return { count, at, step };
}
