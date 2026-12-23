import type { IBuffer, Terminal } from '@xterm/xterm';

type Surface = Pick<Terminal, 'cols' | 'rows' | 'buffer' | 'hasSelection' | 'getSelectionPosition' |
  'select' | 'scrollToLine' | 'scrollToTop' | 'scrollToBottom' | 'scrollLines'>;
type Shell = { term: Surface; launch: number; selectionRevision: number };
type Range = { start: number; end: number; cols: number; type: IBuffer['type'] };
type Direction =
  | { column: true }
  | { origin: number; cols: number; type: IBuffer['type'] }
  | (Range & { anchor: number });
type Press = {
  runtime: WeakRef<Shell>; owner: WeakRef<object>; launch: number; action: number;
  revision: number; range: Range;
};
const commands = new Set(['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home', 'End', 'PageUp', 'PageDown']);

/** xterm returns sorted, end-exclusive coordinates, including scrollback. */
function rangeOf(term: Surface): Range | undefined {
  const { cols, rows, buffer: { active } } = term;
  const selection = term.getSelectionPosition();
  if (!selection) return;
  const { start, end } = selection;
  if (![cols, rows, active.length, active.viewportY, start.x, start.y, end.x, end.y].every(Number.isSafeInteger) ||
      cols < 1 || rows < 1 || rows > active.length || active.length * cols > 8 * 1024 * 1024 ||
      active.viewportY < 0 || active.viewportY + rows > active.length ||
      start.y < 0 || end.y < start.y || end.y >= active.length ||
      start.x < 0 || start.x > cols || end.x < 0 || end.x > cols) return;
  const left = start.y * cols + start.x;
  const right = end.y * cols + end.x;
  return left < right ? { start: left, end: right, cols, type: active.type } : undefined;
}

function sameRange(a: Range, b: Range) {
  return a.type === b.type && a.cols === b.cols && a.start === b.start && a.end === b.end;
}

/** No text is read here. Treat a wide glyph and its continuation as one
 * indivisible cell, including when a vertical move lands on its second half. */
function glyph(buffer: IBuffer, cols: number, offset: number) {
  const row = Math.floor(offset / cols);
  const x = offset % cols;
  const line = buffer.getLine(row);
  if (!line || line.length !== cols) return;
  const width = line.getCell(x)?.getWidth();
  if (width === 1) return { at: offset, width: 1 };
  if (width === 2 && x + 1 < cols && line.getCell(x + 1)?.getWidth() === 0) return { at: offset, width: 2 };
  if (width === 0 && x > 0 && line.getCell(x - 1)?.getWidth() === 2) return { at: offset - 1, width: 2 };
}

/** Local to one panel. A Shift gesture started on selected cells cannot
 * continue in another shell, or turn into PTY bytes when the range goes away. */
export class TerminalSelectionKeys {
  private readonly direction = new WeakMap<Surface, Direction>();
  private readonly held = new Map<string, Press | null>();

  // Keep only the boundary picked on mouse down. A drag towards the left
  // or up has its fixed end on the right. Double-click words start forward.
  pointer(term: Surface, event: MouseEvent) {
    if (event.button !== 0) return;
    this.direction.delete(term);
    if (event.altKey) {
      // The public API cannot set a rectangle. Never silently flatten one.
      this.direction.set(term, { column: true });
      return;
    }
    if (event.detail !== 1 || !(event.target instanceof Element)) return;
    const screen = event.target.closest('.xterm-screen')?.getBoundingClientRect();
    if (!screen?.width || !screen.height) return;
    const { cols, rows, buffer: { active } } = term;
    const x = Math.ceil((event.clientX - screen.left) * cols / screen.width - 0.5);
    const y = Math.max(0, Math.ceil((event.clientY - screen.top) * rows / screen.height) - 1);
    this.direction.set(term, { origin: (active.viewportY + y) * cols + x, cols, type: active.type });
  }

  release(key: string) {
    this.held.delete(key);
  }

  press(event: KeyboardEvent, runtime: Shell, owner: object, action: number, allowed: () => boolean): boolean {
    const key = event.key;
    if (!commands.has(key)) return false;
    if (!event.repeat) this.held.delete(key);
    const held = this.held.get(key);
    if (!event.shiftKey || event.altKey || event.ctrlKey || event.metaKey) return held !== undefined;
    const { term } = runtime;
    try {
      if (!term.hasSelection()) return held !== undefined;
      this.held.set(key, null);
      // Consume even an unverifiable adjustment. Sending it could change the
      // running program's state or clear the very selection the user wants.
      if (event.defaultPrevented || !allowed()) return true;
      const range = rangeOf(term);
      if (!range || (event.repeat && (!held || held.runtime.deref() !== runtime ||
          held.owner.deref() !== owner || held.launch !== runtime.launch || held.action !== action ||
          held.revision !== runtime.selectionRevision || !sameRange(held.range, range)))) return true;
      if (key === 'Home') term.scrollToTop();
      else if (key === 'End') term.scrollToBottom();
      else if (key === 'PageUp' || key === 'PageDown') {
        term.scrollLines(Math.max(1, term.rows - 2) * (key === 'PageUp' ? -1 : 1));
      } else this.move(term, key, range);
      const next = rangeOf(term);
      if (next) this.held.set(key, {
        runtime: new WeakRef(runtime), owner: new WeakRef(owner), launch: runtime.launch,
        action, revision: runtime.selectionRevision, range: next,
      });
    } catch {
      // A disposed or changing buffer no longer owns the gesture.
      this.held.set(key, null);
    }
    return true;
  }

  private move(term: Surface, key: string, range: Range) {
    const { cols, start, end, type } = range;
    const active = term.buffer.active;
    const prior = this.direction.get(term);
    if (prior && 'column' in prior) return;
    let fixed = start;
    if (prior && 'anchor' in prior && sameRange(prior, range)) fixed = prior.anchor;
    if (prior && 'origin' in prior && prior.type === type && prior.cols === cols) {
      // xterm advances a click on a wide cell's continuation to its far edge.
      if (prior.origin === end || (prior.origin === end - 1 && glyph(active, cols, end - 1)?.at === end - 2)) {
        fixed = end - 1;
      }
    }
    const anchor = glyph(active, cols, fixed);
    if (!anchor) return;
    const cursor = glyph(active, cols, anchor.at <= start ? end - 1 : start);
    if (!cursor) return;
    const delta = key === 'ArrowUp' ? -cols : key === 'ArrowDown' ? cols : key === 'ArrowLeft' ? -1 : cursor.width;
    const target = glyph(active, cols, Math.min(active.length * cols - 1, Math.max(0, cursor.at + delta)));
    if (!target) return;
    const left = Math.min(anchor.at, target.at);
    const right = Math.max(anchor.at + anchor.width, target.at + target.width);
    if (left !== start || right !== end) term.select(left % cols, Math.floor(left / cols), right - left);
    this.direction.set(term, { start: left, end: right, anchor: anchor.at, cols, type });
    const row = Math.floor(target.at / cols);
    if (row < active.viewportY) term.scrollToLine(row);
    else if (row >= active.viewportY + term.rows) term.scrollToLine(row - term.rows + 1);
  }
}
