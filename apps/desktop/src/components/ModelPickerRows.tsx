import { useCallback, useLayoutEffect, useMemo, useState, type RefObject } from 'react';
import type { StagedMedia } from '../lib/inputMedia';
import type { ModelPickerRow } from '../lib/modelPicker';
import { modelPageIndex, modelWindowIndices, modelWindowRange, modelWindows } from '../lib/modelWindow';

type Bounds = ReturnType<typeof modelWindowRange>;

export function useModelPickerRows(
  listRef: RefObject<HTMLDivElement | null>,
  groups: readonly { models: ModelPickerRow[]; folded: boolean }[],
  enabled: boolean,
  staged?: StagedMedia,
) {
  const layout = useMemo(() => enabled ? modelWindows(groups, staged) : null, [groups, enabled, staged]);
  const [visible, setVisible] = useState<{ owner: typeof layout; ranges: Bounds[] } | null>(null);

  const measure = useCallback(() => {
    const list = listRef.current;
    if (!layout || !list) return;
    // The list is the positioned parent. Provider headings and folds keep
    // their actual layout, including when an interface scale is applied.
    const blocks = list.querySelectorAll<HTMLElement>('.model-picker-window');
    if (blocks.length !== layout.length) return;
    const top = list.scrollTop;
    const height = list.clientHeight;
    const ranges = layout.map((group, i) => modelWindowRange(group, top - blocks[i].offsetTop, height));
    setVisible((prior) => prior?.owner === layout &&
      prior.ranges.every(([a, b], i) => a === ranges[i][0] && b === ranges[i][1])
      ? prior : { owner: layout, ranges });
  }, [layout, listRef]);

  useLayoutEffect(() => {
    const list = listRef.current;
    if (!layout || !list) return;
    measure();
    if (typeof ResizeObserver === 'undefined') return;
    let active = true;
    const observer = new ResizeObserver(() => { if (active) measure(); });
    observer.observe(list);
    return () => { active = false; observer.disconnect(); };
  }, [layout, listRef, measure]);

  function group(index: number, active: number, focused: number) {
    const { models } = groups[index];
    if (!layout) return { models };
    const block = layout[index];
    const range = visible?.owner === layout ? visible.ranges[index] : [0, 0] as const;
    return {
      height: block.offsets[block.offsets.length - 1],
      models: modelWindowIndices(block, range, active, focused).map((i) => models[i]),
      position(flatIndex: number) {
        const i = flatIndex - block.first;
        const top = block.offsets[i];
        return { top, height: block.offsets[i + 1] - top };
      },
    };
  }

  function page(current: number, direction: -1 | 1) {
    const list = listRef.current;
    if (!list || !layout) return;
    const tops = Array.from(list.querySelectorAll<HTMLElement>('.model-picker-window'), (block) => block.offsetTop);
    return modelPageIndex(layout, tops, list.clientHeight, current, direction);
  }

  return { group, page, measure: layout ? measure : undefined };
}
