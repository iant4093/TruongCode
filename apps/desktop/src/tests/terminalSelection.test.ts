import { describe, expect, it, vi } from 'vitest';
import { terminalSelection } from '../lib/terminalSelection';

interface Range {
  start: { x: number; y: number };
  end: { x: number; y: number };
}

function surface(range: Range, text = 'selection') {
  const hidden = new Set<string>();
  const getSelection = vi.fn(() => text);
  const getSelectionPosition = vi.fn(() => range);
  const active = {
    type: 'normal',
    viewportY: 5000,
    length: 5024,
    getLine: (row: number) => ({
      length: row === 2 ? 16 : 10,
      getCell: (col: number) => ({ isInvisible: () => Number(hidden.has([row, col].join(':'))) }),
    }),
  };
  const term = { getSelection, getSelectionPosition, cols: 10, buffer: { active } };
  return {
    capture: () => terminalSelection(term as unknown as Parameters<typeof terminalSelection>[0]),
    hidden, getSelection, getSelectionPosition, term,
  };
}
const position = (x: number, y: number, end: number, bottom = y) => ({
  start: { x, y }, end: { x: end, y: bottom },
});

describe('terminal selection transfer boundaries', () => {
  it.each(['日本語 e\u0301', 'wide 🐈', 'split\nrow', 'first\r\nsecond', '  column\n  block'])(
    'uses xterm’s original text and checks scrollback cells for %s', (text) => {
      const { capture, hidden, getSelection } = surface(position(1, 3, 6, 5), text);
      hidden.add('3:0').add('5:6');
      const selection = capture();
      expect(selection?.current()).toBe(true);
      expect(getSelection).not.toHaveBeenCalled();
      expect(selection?.read()).toBe(text);
      expect(getSelection).toHaveBeenCalledOnce();
    });

  it.each(['2:1', '2:15', '3:0', '3:9', '4:6'])(
    'rejects concealed cells across a resize, wrap or rectangle at %s before reading data', (cell) => {
      const { capture, hidden, getSelection } = surface(position(7, 2, 1, 4));
      hidden.add(cell);
      expect(capture()).toBeNull();
      expect(getSelection).not.toHaveBeenCalled();
    });

  it('rechecks the exact buffer and coordinates at activation without retaining the selection', () => {
    const { capture, hidden, getSelection, getSelectionPosition, term } = surface(position(1, 5, 6));
    const selected = capture()!;
    hidden.add('5:5');
    expect(selected.read()).toBeNull();
    hidden.clear();
    getSelectionPosition.mockReturnValue(position(0, 5, 5));
    expect(selected.current()).toBe(false);
    getSelectionPosition.mockReturnValue(position(1, 5, 6));
    term.buffer.active = { ...term.buffer.active };
    expect(selected.read()).toBeNull();
    expect(getSelection).not.toHaveBeenCalled();
  });

  it('refuses empty, uninspectable, unbounded or invalid cell ranges without reading raw selection', () => {
    for (const range of [position(1, 0, 1), position(-1, 0, 3), position(0, 0, 11), position(0, 3, 1, 2),
      position(0, 0, 1, 5024), position(1.2, 0, 8), position(1, 3, 0, Number.NaN)]) {
      const { capture, getSelection } = surface(range);
      expect(capture()).toBeNull();
      expect(getSelection).not.toHaveBeenCalled();
    }
    for (const line of [undefined, { length: 9_000_000 }, { length: 10, getCell: () => undefined }]) {
      const { capture, term, getSelection } = surface(position(1, 0, 1, 1));
      Object.assign(term.buffer.active, { getLine: () => line });
      expect(capture()).toBeNull();
      expect(getSelection).not.toHaveBeenCalled();
    }
  });
});
