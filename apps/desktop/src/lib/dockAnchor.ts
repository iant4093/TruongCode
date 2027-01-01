import { findScale } from './findDom';
import { captureFindPosition, restoreFindPosition, type FindPosition } from './findPosition';

// A section can be several screens tall. Hold one visible character in
// its original text node, without modifying the user's selection.
function visibleLine(position: FindPosition) {
  const { scroller, section, probe } = position;
  const doc = scroller.ownerDocument;
  const view = scroller.getBoundingClientRect();
  const scale = findScale(scroller, view);
  const x = view.left + view.width / 2;
  const y = view.top + probe * scale;
  const point = doc.caretPositionFromPoint?.(x, y);
  const webkit = doc as Document & { caretRangeFromPoint?: (x: number, y: number) => Range | null };
  const caret = point ? null : webkit.caretRangeFromPoint?.(x, y);
  const node = point?.offsetNode ?? caret?.startContainer;
  const index = point?.offset ?? caret?.startOffset;
  if (!(node instanceof Text) || !node.length || index == null || !section.contains(node)) return;
  const range = doc.createRange();
  const start = Math.min(index, node.length - 1);
  range.setStart(node, start);
  range.setEnd(node, start + 1);
  const rect = range.getBoundingClientRect?.();
  if (!rect?.height || rect.bottom <= view.top || rect.top >= view.bottom ||
      rect.right <= view.left || rect.left >= view.right) return;
  return { range, node, start, text: node.data, offset: (rect.top - view.top) / scale };
}

/** Restore in the dock's layout commit. Nothing survives to override
 * a subsequent wheel, keyboard jump or focus change. */
export function captureDockAnchor(scroller: HTMLElement) {
  const position = captureFindPosition(scroller, false);
  if (!position || position.pinned) return;
  const { turn, turnId, section } = position;
  const line = visibleLine(position);
  return () => {
    if (!scroller.isConnected || !scroller.contains(turn) || turn.dataset.turnId !== turnId ||
        !turn.contains(section) || (line && (line.range.startContainer !== line.node ||
          line.range.startOffset !== line.start || line.node.data !== line.text))) return;
    // Complete only the transcript width change. The dock keeps its
    // normal entrance, and a reader never has to chase rewrapping text.
    const shell = scroller.closest('.workbench-shell');
    for (const animation of shell?.getAnimations?.() ?? []) {
      if ('transitionProperty' in animation && animation.transitionProperty === 'margin-right' &&
          animation.playState === 'running' && animation.playbackRate) animation.finish();
    }
    const rect = line?.range.getBoundingClientRect();
    if (!line || !rect?.height) return restoreFindPosition(scroller, position);
    const scale = findScale(scroller, scroller.getBoundingClientRect());
    const box = section.getBoundingClientRect();
    const offset = line.offset - (rect.top - box.top) / scale;
    return restoreFindPosition(scroller, { ...position, offset, height: box.height / scale });
  };
}
