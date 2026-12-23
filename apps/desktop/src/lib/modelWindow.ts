import type { ModelPickerRow } from './modelPicker';
import { mediaConflict, mediaLabel, type StagedMedia } from './inputMedia';

// Small catalogs, filtered results and screen-reader navigation keep every
// option mounted. The scrollable picker uses two single-line text rows, with
// a third line for chat-only routes, media labels and attachment conflicts.
export const MODEL_WINDOW_THRESHOLD = 128;
const OVERSCAN = 240;
export interface ModelWindow {
  first: number;
  offsets: number[];
}

export function modelWindows(groups: readonly { models: readonly ModelPickerRow[]; folded: boolean }[],
  staged?: StagedMedia): ModelWindow[] {
  let first = 0;
  return groups.map((group) => {
    const offsets = [0];
    if (!group.folded) {
      for (const row of group.models) {
        const media = row.input_media;
        // A route without media metadata can still have a conflict:
        // recordings require explicit support from the selected model.
        const extra = row.chatOnly || (media && mediaLabel(media)) || (staged && mediaConflict(media, staged));
        offsets.push(offsets[offsets.length - 1] + (extra ? 60 : 44));
      }
    }
    const layout = { first, offsets };
    first += offsets.length - 1;
    return layout;
  });
}

function rowAt(offsets: readonly number[], y: number) {
  let low = 0;
  let high = offsets.length - 1;
  while (low < high) {
    const mid = (low + high) >>> 1;
    if (offsets[mid + 1] <= y) low = mid + 1;
    else high = mid;
  }
  return low;
}

/** Range in one provider, relative to the actual top of its options. */
export function modelWindowRange({ offsets }: ModelWindow, top: number, height: number) {
  const start = rowAt(offsets, top - OVERSCAN);
  const end = top + height + OVERSCAN;
  return [start, end <= 0 ? 0 : Math.min(offsets.length - 1, rowAt(offsets, end) + 1)] as const;
}

/** Keep the combobox's active descendant and any focused favourite control
 * mounted even after an independent scroll. Pins never expand the range. */
export function modelWindowIndices(layout: ModelWindow, visible: readonly [number, number],
  active: number, focused: number) {
  const indices = new Set<number>();
  for (let i = visible[0]; i < visible[1]; i++) indices.add(i);
  for (const pin of [active, focused]) {
    const i = pin - layout.first;
    if (i >= 0 && i + 1 < layout.offsets.length) indices.add(i);
  }
  return Array.from(indices).sort((a, b) => a - b);
}

/** Page by physical height, including intervening provider headers. Counting
 * the first mounted row repeatedly skips options when the next rows are taller. */
export function modelPageIndex(layout: readonly ModelWindow[], tops: readonly number[], height: number,
  current: number, direction: -1 | 1) {
  const source = layout.findIndex(({ first, offsets }) => current >= first && current < first + offsets.length - 1);
  if (source < 0 || tops.length !== layout.length || height <= 0) return;
  const { first, offsets } = layout[source];
  const i = current - first;
  const distance = Math.max(1, height - (offsets[i + 1] - offsets[i]));
  const y = tops[source] + offsets[i] + direction * distance;
  let target = 0;
  for (let n = 0; n < layout.length; n++) {
    const group = layout[n];
    const count = group.offsets.length - 1;
    if (!count) continue;
    if (y < tops[n]) {
      if (direction > 0) target = group.first;
      break;
    }
    const row = rowAt(group.offsets, y - tops[n]);
    target = group.first + Math.min(count - 1, row);
    if (row < count) break;
  }
  const last = layout[layout.length - 1];
  return direction < 0 ? Math.max(0, Math.min(target, current - 1))
    : Math.min(last.first + last.offsets.length - 2, Math.max(target, current + 1));
}
