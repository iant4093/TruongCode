export interface QueueRow {
  top: number;
  height: number;
}

export type QueueLift = {
  from: number;
  to: number;
  offset: number;
  pitch: number;
};

/** Measure the untransformed list. A long prompt or a narrow layout can
 * give each row a different height. A pointer crosses a slot at its midpoint. */
export function liftQueueRow(rows: QueueRow[], from: number, move: { delta: number } | { to: number }): QueueLift {
  const row = rows[from];
  const last = rows.at(-1)!;
  const gap = rows.length > 1 ? rows[1].top - rows[0].top - rows[0].height : 0;
  const pitch = row.height + gap;
  if ('to' in move) {
    const to = Math.max(0, Math.min(rows.length - 1, move.to));
    const offset = rows[to].top - row.top + (to > from ? rows[to].height - row.height : 0);
    return { from, to, offset, pitch };
  }
  const offset = Math.max(rows[0].top - row.top,
    Math.min(last.top + last.height - row.top - row.height, move.delta));
  const top = row.top + offset;
  let to = from;
  if (offset < 0) {
    while (to > 0 && top < rows[to - 1].top + rows[to - 1].height / 2) to--;
  } else {
    while (to + 1 < rows.length && top + row.height > rows[to + 1].top + rows[to + 1].height / 2) to++;
  }
  return { from, to, offset, pitch };
}

export function queueOffset(lift: QueueLift | null, index: number): number {
  if (!lift) return 0;
  const { from, to, offset, pitch } = lift;
  if (index === from) return offset;
  if (index > from && index <= to) return -pitch;
  if (index < from && index >= to) return pitch;
  return 0;
}
