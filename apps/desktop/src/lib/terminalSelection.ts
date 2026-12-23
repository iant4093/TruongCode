import type { Terminal } from '@xterm/xterm';

type Surface = Pick<Terminal, 'cols' | 'buffer' | 'getSelectionPosition' | 'getSelection'>;

/** A menu owns a range, never a retained copy of the selected text. */
export interface TerminalSelection {
  current: () => boolean;
  read: () => string | null;
}

/** xterm's getSelection() includes SGR 8 concealed characters. Verify the
 * underlying cells before asking xterm for text, including scrollback.
 * The public selection API does not expose column mode. Cover both shapes
 * when a rectangular drag ends to the left of its starting column. */
export function terminalSelection(term: Surface): TerminalSelection | null {
  try {
    const range = term.getSelectionPosition();
    if (!range) return null;
    const { start: { x, y }, end: { x: right, y: bottom } } = range;
    const { cols, buffer: { active } } = term;
    const { type } = active;
    if (![x, y, right, bottom, cols, active.length].every(Number.isSafeInteger) ||
        cols < 1 || y < 0 || bottom < y || bottom >= active.length ||
        x < 0 || x > cols || right < 0 || right > cols || (y === bottom && right <= x)) return null;

    function visible() {
      // 5,000 scrollback lines plus a full viewport at the maximum PTY
      // width fit comfortably. Bound even an invalid or oversized buffer.
      let budget = 8 * 1024 * 1024;
      const reuse = active.getNullCell?.();
      for (let row = y; row <= bottom; row++) {
        const line = active.getLine(row);
        if (!line || !Number.isSafeInteger(line.length) || line.length < 1) return false;
        const from = row === y ? Math.min(x, right) : 0;
        // After a resize a historical row may be wider than term.cols.
        const to = row === bottom ? Math.max(x, right) : line.length;
        if (from > to || to > line.length || (budget -= 1 + to - from) < 0) return false;
        for (let col = from; col < to; col++) {
          if (line.getCell(col, reuse)?.isInvisible() !== 0) return false;
        }
      }
      return true;
    }
    if (!visible()) return null;
    function current() {
      try {
        const next = term.getSelectionPosition();
        return term.buffer.active === active && active.type === type && term.cols === cols &&
          next?.start.x === x && next.start.y === y && next.end.x === right && next.end.y === bottom;
      } catch {
        return false;
      }
    }
    return {
      current,
      read() {
        try {
          return current() && visible() ? term.getSelection() || null : null;
        } catch {
          return null;
        }
      },
    };
  } catch {
    // Closing, reflowing and incomplete terminals cannot prove visibility.
    return null;
  }
}

/** A selected Windows terminal handles the ordinary Edit > Copy shortcuts.
 * With no selection Ctrl+C continues to interrupt the foreground program. */
export function windowsSelectionCopy(event: KeyboardEvent): boolean {
  return event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey &&
    (event.key.toLowerCase() === 'c' || event.key === 'Insert' ||
      ((!event.key || event.key === '\x03') && event.code === 'KeyC'));
}

/** The browser can target the page when a DOM selection starts outside
 * xterm. Never let a range crossing its renderer fall back to raw DOM text. */
export function selectionIntersectsTerminal(container: HTMLElement, target: EventTarget | null): boolean {
  if (target instanceof Node && container.contains(target)) return true;
  if (target instanceof Element && target.closest('input, textarea')) return false;
  const selection = container.ownerDocument.getSelection();
  if (!selection || selection.isCollapsed) return false;
  for (let index = 0; index < selection.rangeCount; index++) {
    if (selection.getRangeAt(index).intersectsNode(container)) return true;
  }
  return false;
}
