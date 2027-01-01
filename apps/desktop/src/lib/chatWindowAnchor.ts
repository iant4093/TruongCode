// A single message can fill many screens. Use a character near the top
// of the pane where available, without touching the reader's selection.
function lineAt(row: Element, frame: DOMRect, y: number) {
  const doc = row.ownerDocument;
  const x = frame.left + frame.width / 2;
  const point = doc.caretPositionFromPoint?.(x, y);
  const webkit = doc as Document & { caretRangeFromPoint?: (x: number, y: number) => Range | null };
  const caret = point ? null : webkit.caretRangeFromPoint?.(x, y);
  const node = point?.offsetNode ?? caret?.startContainer;
  const offset = point?.offset ?? caret?.startOffset;
  if (!(node instanceof Text) || !node.length || offset == null || !row.contains(node)) return;
  const start = Math.min(offset, node.length - 1);
  const source = node.data;
  const measure = () => {
    // Appending a streamed suffix can collapse a previously live Range.
    // Rebuild it only in the same text node with the original prefix.
    if (!row.contains(node) || !node.data.startsWith(source)) return;
    const range = doc.createRange();
    range.setStart(node, start);
    range.setEnd(node, start + 1);
    return range.getBoundingClientRect?.();
  };
  const rect = measure();
  if (!rect?.height || rect.bottom <= frame.top || rect.top >= frame.bottom) return;
  return { measure, top: rect.top };
}

/** Keep the original destination even if a temporary expansion clamps
 * the pane at the end. The keyed article belongs to this mounted chat
 * only. A new scroll in the same layout retires the old position. */
export function captureChatWindowAnchor(log: HTMLElement) {
  if (!log.isConnected || log.ownerDocument.hidden || log.closest('[inert]')) return;
  const column = log.querySelector(':scope > .chat-window-column');
  const frame = log.getBoundingClientRect();
  let { clientHeight: height, clientWidth: width, scrollHeight: content, scrollTop: top } = log;
  if (!column || !frame.height || !height || !width) return;
  const scale = frame.height / height;
  const y = frame.top + Math.min(frame.height / 3, 16 * scale);
  const rows = column.children;
  let first = 0;
  let end = rows.length;
  while (first < end) {
    const mid = (first + end) >>> 1;
    if (rows[mid].getBoundingClientRect().bottom <= y) first = mid + 1;
    else end = mid;
  }
  const row = rows[first];
  if (!row?.matches('article.chat-window-message')) return;
  const role = row.getAttribute('data-role');
  const box = row.getBoundingClientRect();
  if (box.top >= frame.bottom || !box.height) return;
  const line = lineAt(row, frame, y);
  const offset = ((line?.top ?? box.top) - frame.top) / scale;
  return () => {
    if (!log.isConnected || !log.contains(row) || row.parentElement !== column || row.getAttribute('data-role') !== role ||
        log.ownerDocument.hidden || log.closest('[inert]')) return false;
    if (height === log.clientHeight && width === log.clientWidth && content === log.scrollHeight) {
      return Math.abs(log.scrollTop - top) <= 1;
    }
    const view = log.getBoundingClientRect();
    const rect = line ? line.measure() : row.getBoundingClientRect();
    if (!view.height || !rect?.height || !log.clientHeight || !log.clientWidth) return false;
    height = log.clientHeight;
    width = log.clientWidth;
    content = log.scrollHeight;
    const next = log.scrollTop + (rect.top - view.top) * height / view.height - offset;
    const target = Math.max(0, Math.min(next, content - height));
    if (Math.abs(log.scrollTop - target) > 1) log.scrollTop = target;
    top = log.scrollTop;
    return true;
  };
}
