// @vitest-environment jsdom
import { describe, expect, it, vi } from 'vitest';
import { TerminalSelectionKeys } from '../lib/terminalSelectionKeys';

type Range = { start: { x: number; y: number }; end: { x: number; y: number } };
const range = (x: number, y: number, right: number, bottom = y): Range =>
  ({ start: { x, y }, end: { x: right, y: bottom } });

function fixture(initial = range(2, 5, 5), keys = new TerminalSelectionKeys()) {
  let selected: Range | undefined = initial;
  const widths = new Map<number, number>();
  const getSelection = vi.fn(() => { throw new Error('Do not read cell contents'); });
  const cols = 10;
  const buffer = {
    type: 'normal', viewportY: 4, length: 20,
    getLine: (y: number) => ({
      length: cols, getCell: (x: number) => ({ getWidth: () => widths.get(y * cols + x) ?? 1 }),
    }),
  };
  const term = {
    buffer: { active: buffer }, cols, rows: 4,
    getSelection, hasSelection: () => !!selected, getSelectionPosition: () => selected,
    select: vi.fn((x: number, y: number, length: number) => {
      const last = x + length - 1;
      selected = range(x, y, last % cols + 1, y + Math.floor(last / cols));
      shell.selectionRevision++;
    }),
    scrollToLine: vi.fn(), scrollLines: vi.fn(), scrollToTop: vi.fn(), scrollToBottom: vi.fn(),
  };
  const shell = { term, launch: 1, selectionRevision: 0 };
  const context = { owner: {}, action: 0, allowed: true };
  function press(key: string, mods: KeyboardEventInit = {}) {
    const event = new KeyboardEvent('keydown', { key, shiftKey: true, ...mods });
    return keys.press(event, shell as unknown as Parameters<typeof keys.press>[1], context.owner,
      context.action, () => context.allowed);
  }
  const pointer = (x: number, y: number, altKey = false) => {
    const screen = document.createElement('div');
    screen.className = 'xterm-screen';
    screen.getBoundingClientRect = () => new DOMRect(23, 36, 100, 80);
    screen.addEventListener('mousedown', event => keys.pointer(term as unknown as Parameters<typeof keys.pointer>[0], event));
    screen.dispatchEvent(new MouseEvent('mousedown', {
      clientX: 23 + 10 * x, clientY: 36 + 20 * (y - buffer.viewportY) + 7, detail: 1, altKey,
    }));
  };
  return {
    keys, press, pointer, term, shell, buffer, context, widths,
    current: () => selected, set: (next?: Range) => { selected = next; },
  };
}

describe('terminal keyboard selection', () => {
  it('keeps a reverse drag anchored, including crossing and returning to the starting cell', () => {
    const f = fixture();
    f.pointer(5, 5);
    f.press('ArrowLeft');
    expect(f.current()).toEqual(range(1, 5, 5));
    for (let i = 0; i < 3; i++) f.press('ArrowRight', { repeat: i > 0 });
    expect(f.current()).toEqual(range(4, 5, 5));
    f.press('ArrowRight', { repeat: true });
    expect(f.current()).toEqual(range(4, 5, 6));
    f.press('ArrowUp');
    expect(f.current()).toEqual(range(5, 4, 5, 5));
    expect(f.term.getSelection).not.toHaveBeenCalled();
  });

  it('treats a wide character as one unit in both directions and on vertical landings', () => {
    const f = fixture();
    f.widths.set(55, 2).set(56, 0).set(63, 2).set(64, 0);
    f.press('ArrowRight');
    expect(f.current()).toEqual(range(2, 5, 7));
    f.press('ArrowLeft');
    expect(f.current()).toEqual(range(2, 5, 5));
    f.press('ArrowDown');
    expect(f.current()).toEqual(range(2, 5, 5, 6));
    expect(f.term.getSelection).not.toHaveBeenCalled();
  });

  it('retains the far edge when a reverse drag starts on a continuation cell', () => {
    const f = fixture(range(3, 5, 7));
    f.widths.set(53, 2).set(54, 0).set(55, 2).set(56, 0);
    f.pointer(6, 5);
    f.press('ArrowLeft');
    expect(f.current()).toEqual(range(2, 5, 7));
    f.press('ArrowRight');
    f.press('ArrowRight');
    expect(f.current()).toEqual(range(5, 5, 7));
  });

  it('crosses a soft wrap and shows newly selected rows without losing the start', () => {
    const f = fixture(range(8, 7, 10));
    f.press('ArrowRight');
    expect(f.current()).toEqual(range(8, 7, 1, 8));
    expect(f.term.scrollToLine).toHaveBeenLastCalledWith(5);
    f.press('ArrowLeft');
    expect(f.current()).toEqual(range(8, 7, 10));
    f.set(range(1, 4, 3));
    f.press('ArrowUp');
    expect(f.current()).toEqual(range(2, 3, 2, 4));
    expect(f.term.scrollToLine).toHaveBeenLastCalledWith(3);
  });

  it('clamps to existing cells and scrolls by two lines less than the visible height', () => {
    const f = fixture(range(0, 0, 1));
    f.press('ArrowLeft');
    expect(f.current()).toEqual(range(0, 0, 1));
    f.set(range(8, 19, 10));
    f.press('ArrowRight');
    expect(f.current()).toEqual(range(8, 19, 10));
    f.press('Home'); f.press('PageDown'); f.press('PageUp'); f.press('End');
    expect(f.term.scrollToTop).toHaveBeenCalledOnce();
    expect(f.term.scrollLines.mock.calls).toEqual([[2], [-2]]);
    expect(f.term.scrollToBottom).toHaveBeenCalledOnce();
    expect(f.term.select).not.toHaveBeenCalled();
  });

  it('preserves block drags and rejects missing or invalid cell boundaries without a text read', () => {
    const f = fixture();
    f.pointer(2, 5, true);
    expect(f.press('ArrowRight')).toBe(true);
    f.pointer(2, 5);
    f.widths.set(55, 0);
    expect(f.press('ArrowRight')).toBe(true);
    for (const bad of [range(0, 0, 0), range(0, 0, 20), range(0, -1, 10), range(0, 0, 10, 20)]) {
      f.set(bad);
      expect(f.press('ArrowLeft')).toBe(true);
    }
    f.set(range(2, 5, 5));
    f.buffer.getLine = () => { throw new Error('disposed'); };
    expect(f.press('ArrowRight')).toBe(true);
    f.term.hasSelection = () => { throw new Error('disposed'); };
    expect(f.press('ArrowRight')).toBe(true);
    f.term.hasSelection = () => false;
    expect(f.press('ArrowRight', { repeat: true })).toBe(true);
    expect(f.press('ArrowRight')).toBe(false);
    expect(f.term.select).not.toHaveBeenCalled();
    expect(f.term.getSelection).not.toHaveBeenCalled();
  });

  it.each(['change', 'focus', 'owner', 'restart', 'buffer', 'trim', 'clear', 'pane', 'blocked'])(
    'never transfers a held adjustment after %s', (cause) => {
      const f = fixture();
      expect(f.press('ArrowRight')).toBe(true);
      const next = cause === 'pane' ? fixture(undefined, f.keys) : f;
      if (cause === 'change') f.shell.selectionRevision++;
      if (cause === 'focus') f.context.action++;
      if (cause === 'owner') f.context.owner = {};
      if (cause === 'restart') f.shell.launch++;
      if (cause === 'buffer') f.buffer.type = 'alternate';
      if (cause === 'trim') f.set(range(2, 4, 6));
      if (cause === 'clear') f.set(undefined);
      if (cause === 'blocked') f.context.allowed = false;
      next.term.select.mockClear();
      expect(next.press('ArrowRight', { repeat: true })).toBe(true);
      expect(next.press('ArrowRight', { repeat: true, shiftKey: false })).toBe(true);
      expect(next.term.select).not.toHaveBeenCalled();
      next.keys.release('ArrowRight');
      expect(next.press('ArrowRight', { shiftKey: false })).toBe(false);
    },
  );

  it('leaves other shortcuts and unselected shells alone in both buffers', () => {
    const f = fixture();
    expect(f.press('ArrowRight', { altKey: true })).toBe(false);
    expect(f.press('ArrowUp', { ctrlKey: true })).toBe(false);
    expect(f.press('PageUp', { metaKey: true })).toBe(false);
    expect(f.press('Enter')).toBe(false);
    f.set(undefined);
    for (const type of ['normal', 'alternate']) {
      f.buffer.type = type;
      for (const key of ['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'PageDown', 'PageUp', 'Home', 'End']) {
        expect(f.press(key)).toBe(false);
      }
    }
    expect(f.term.select).not.toHaveBeenCalled();
  });
});
