import { findScale } from './findDom';

const bands = 128;
const ticks = 64;
export const MIN_REVIEW_OVERVIEW_ROWS = 24;
const clamp = (value: number, max: number) => Math.max(0, Math.min(max, value));

interface Row {
  top: number;
  bottom: number;
  change?: 'add' | 'remove';
  comment?: boolean;
  find?: 'match' | 'current';
}

export interface OverviewMark {
  kind: 'add' | 'remove' | 'mixed' | 'comment' | 'match' | 'current';
  from: number;
  to: number;
  anchor: number;
}

// Quantize to a fixed budget, retaining real scroll destinations rather than
// rounded pixel positions. Split rows may arrive out of visual order.
export function overviewMarks(rows: Iterable<Row>, height: number) {
  const changes = new Uint8Array(bands);
  const anchors = new Float64Array(bands).fill(Infinity);
  const comments = new Map<number, OverviewMark>();
  const find = new Map<number, OverviewMark>();
  const marks: OverviewMark[] = [];
  if (!(height > 0 && Number.isFinite(height))) return marks;
  for (const row of rows) {
    if (!(row.bottom > row.top && row.top >= 0 && row.top < height)) continue;
    const position = row.top / height;
    if (row.change) {
      const end = Math.ceil(Math.min(1, row.bottom / height) * bands);
      for (let i = Math.floor(position * bands); i < end; i++) {
        changes[i] |= row.change === 'add' ? 1 : 2;
        anchors[i] = Math.min(anchors[i], row.top);
      }
    }
    const tick = Math.floor(position * ticks);
    if (row.comment && !comments.has(tick)) {
      comments.set(tick, { kind: 'comment', from: position, to: position, anchor: row.top });
    }
    if (row.find && (!find.has(tick) || row.find === 'current')) {
      find.set(tick, { kind: row.find, from: position, to: position, anchor: row.top });
    }
  }
  for (let i = 0; i < bands;) {
    let mask = changes[i];
    const first = i++;
    if (!mask) continue;
    // Treat a contiguous block of removals and additions as one
    // replacement, even when it spans several projection buckets.
    while (i < bands && changes[i]) mask |= changes[i++];
    marks.push({
      kind: mask === 1 ? 'add' : mask === 2 ? 'remove' : 'mixed',
      from: first / bands, to: i / bands, anchor: anchors[first],
    });
  }
  return marks.concat([...comments.values()], [...find.values()]);
}

export interface ReviewOverviewModel {
  header: number;
  height: number;
  limit: number;
  thumb: number;
  marks: OverviewMark[];
}

// Read dimensions on file, content, layout or size changes only. No diff
// parsing, retained row references, or per-row work on scroll or drag.
export function measureOverview(pane: HTMLElement, comments: boolean): ReviewOverviewModel | null {
  const header = pane.querySelector<HTMLElement>('.review-diff-head')?.offsetHeight ?? 0;
  const height = pane.clientHeight - header;
  const limit = pane.scrollHeight - pane.clientHeight;
  // Short windows scroll the entire Review panel. Their native scrollbar
  // already serves the whole pane, including tools and the file picker.
  if (pane.clientWidth < 240 || height < 96 || limit < 24 || getComputedStyle(pane).overflowY === 'visible') return null;
  const body = pane.querySelector('.review-diff-view');
  if (!body) return null;
  const lines = body.querySelectorAll<HTMLElement>('.diff-line[data-review-anchor]');
  if (lines.length < MIN_REVIEW_OVERVIEW_ROWS || lines.length > 32768) return null;
  const bounds = pane.getBoundingClientRect();
  const scale = findScale(pane, bounds);
  const offset = pane.scrollTop - header;
  const distinct = new Set<number>();
  function* rows(): Generator<Row> {
    for (const line of lines) {
      const change = line.classList.contains('diff-line-add') ? 'add' :
        line.classList.contains('diff-line-remove') ? 'remove' : undefined;
      const comment = comments && line.classList.contains('has-review-comments');
      const hit = line.dataset.reviewHit;
      if (!change && !comment && !hit && distinct.size >= MIN_REVIEW_OVERVIEW_ROWS) continue;
      const rect = line.getBoundingClientRect();
      if (!rect.height) continue;
      if (distinct.size < MIN_REVIEW_OVERVIEW_ROWS) distinct.add(rect.top);
      const top = Math.max(0, (rect.top - bounds.top) / scale + offset);
      yield { top, bottom: top + rect.height / scale, change, comment,
        find: hit === 'match' || hit === 'current' ? hit : undefined };
    }
  }
  const extent = limit + height;
  const marks = overviewMarks(rows(), extent);
  if (!marks.length || distinct.size < MIN_REVIEW_OVERVIEW_ROWS) return null;
  return { header, height, limit, thumb: Math.max(16, height * height / extent), marks };
}

export function overviewThumb(model: ReviewOverviewModel, scroll: number) {
  return clamp(scroll / model.limit, 1) * (model.height - model.thumb);
}

export function overviewScroll(model: ReviewOverviewModel, top: number) {
  return clamp(top / (model.height - model.thumb), 1) * model.limit;
}

export function overviewKey(model: ReviewOverviewModel, scroll: number, key: string) {
  if (key === 'Home') return 0;
  if (key === 'End') return model.limit;
  if (key === 'PageDown' || key === 'PageUp') {
    return clamp(scroll + (key === 'PageDown' ? 1 : -1) * (model.height - 20), model.limit);
  }
  if (key !== 'ArrowDown' && key !== 'ArrowUp') return;
  const forward = key === 'ArrowDown';
  let target = forward ? model.limit : 0;
  for (const mark of model.marks) {
    if (!(mark.to > mark.from)) continue;
    // WebKit rounds the scroll destination to physical pixels before
    // reporting a logical position. At 90% zoom the error can exceed 1px.
    if (forward && mark.anchor > scroll + 2) target = Math.min(target, mark.anchor);
    if (!forward && mark.anchor < scroll - 2) target = Math.max(target, mark.anchor);
  }
  return target;
}
