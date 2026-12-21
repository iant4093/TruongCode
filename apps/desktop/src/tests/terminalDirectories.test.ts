import type { Terminal } from '@xterm/xterm';
import { describe, expect, it, vi } from 'vitest';
import {
  terminalDirectories, terminalDirectoryHint, TERMINAL_DIRECTORY_LIMIT,
} from '../lib/terminalDirectories';

const one = 'file://localhost/work/one';
const two = 'file:///work/two';

function fixture() {
  const removed = vi.fn();
  let report!: (text: string) => boolean;
  let feed!: () => void;
  let erase!: (params: number[]) => boolean;
  let moved!: () => void;
  let switchBuffer!: () => void;
  const barrier: (() => void)[] = [];
  const writes: string[] = [];
  const rows = new Map<number, string>();
  const buffer = {
    baseY: 0, cursorY: 0, cursorX: 0, length: 5400, type: 'normal',
    getLine(y: number) {
      return { translateToString: (_: boolean, x = 0) => (rows.get(y) ?? '').slice(x).trimEnd() };
    },
  };
  function marker() {
    const callbacks: (() => void)[] = [];
    const entry = {
      line: buffer.baseY + buffer.cursorY,
      isDisposed: false,
      onDispose(callback: () => void) { callbacks.push(callback); },
      dispose() {
        if (entry.isDisposed) return;
        entry.line = -1;
        entry.isDisposed = true;
        for (const callback of callbacks) callback();
      },
    };
    return entry;
  }
  const markers: ReturnType<typeof marker>[] = [];
  const term = {
    cols: 80, options: { scrollOnEraseInDisplay: false },
    buffer: {
      active: buffer,
      onBufferChange(listener: () => void) { switchBuffer = listener; return { dispose: removed }; },
    },
    parser: {
      registerOscHandler(id: number, listener: typeof report) {
        expect(id).toBe(7);
        report = listener;
        return { dispose: removed };
      },
      registerCsiHandler(id: { final: string }, listener: typeof erase) {
        expect(id.final).toBe('J');
        erase = listener;
        return { dispose: removed };
      },
    },
    registerMarker(offset: number) {
      const entry = marker();
      entry.line += offset;
      markers.push(entry);
      return entry;
    },
    onLineFeed(listener: () => void) { feed = listener; return { dispose: removed }; },
    onCursorMove(listener: () => void) { moved = listener; return { dispose: removed }; },
    write(bytes: string, callback: () => void) { writes.push(bytes); barrier.push(callback); },
  };
  const directories = terminalDirectories(term as unknown as Terminal)!;
  directories.start();
  const drain = () => barrier.shift()!();
  const review = (row: number, column = 0, end = row, endColumn = column + 1) =>
    directories.review({ x: column + 1, y: row + 1 }, { x: endColumn + 1, y: end + 1 });
  return {
    term, directories, markers, buffer, rows, writes, removed, drain, review,
    osc(row: number, raw: string, column = 0) {
      buffer.cursorY = row;
      buffer.cursorX = column;
      expect(report(raw)).toBe(true);
    },
    erase: () => erase([2]),
    move(row: number) { buffer.cursorY = row; moved(); },
    line(row: number) { buffer.cursorY = row; feed(); },
    switchTo(type: string) { buffer.type = type; switchBuffer(); },
  };
}

describe('terminal diagnostic directories', () => {
  it('keeps bounded original file reports for native hostname and path validation', () => {
    for (const hint of [
      one, two, 'file://my-box.local/work/hello%20%E6%96%87', 'file://[::1]/work',
      'FILE://127.0.0.1/C:/Users/Me', 'file:///c/work', 'file:///mnt/c/work',
    ]) expect(terminalDirectoryHint(hint)).toBe(hint);
    for (const malformed of [
      '', '/workspace/path', 'https://localhost/work', 'file://localhost',
      'file://user@host/work', 'file://host:123/work', 'file://%2e/work',
      'file:////server/share', 'file://host//unc/path', 'file:///a/../b', 'file:///%2E%2e',
      'file:///a/./b', 'file:///a//b', 'file:///x/%252f', 'file:///x/%5c', 'file:///x/%2F',
      'file:///x/%3a', 'file:///x?bad', 'file:///x%23bad', 'file:///x%00', 'file:///x/%ff',
      'file:///x/%zz', 'file:///x/\u200b', 'file:///x/\u202e', 'file:///\uFFFD',
      'file:///x\\y', 'file:///x/y ', 'file:///' + 'x'.repeat(4096), 'file:///' + '🕊'.repeat(1025),
    ]) expect(terminalDirectoryHint(malformed)).toBeNull();
  });

  it('resolves scrollback by marker and column, rejecting links crossing a directory boundary', () => {
    const f = fixture();
    f.drain();
    f.osc(4, one);
    f.osc(9, two, 12);
    expect(f.review(1)).toBeTruthy();
    expect(f.review(1)?.directoryHint).toBeUndefined();
    expect(f.review(5)?.directoryHint).toBe(one);
    expect(f.review(9, 2)?.directoryHint).toBe(one);
    expect(f.review(9, 12)?.directoryHint).toBe(two);
    expect(f.review(9, 5, 9, 15)).toBeNull();
    expect(f.review(8, 5, 9, 15)).toBeNull();
    expect(f.review(10)?.directoryHint).toBe(two);
    f.term.cols = 60;
    expect(f.review(9, 13)).toBeNull();
    expect(f.review(10)?.directoryHint).toBe(two);
    f.markers[1]!.line -= 2;
    expect(f.review(8)?.directoryHint).toBe(two);
    f.markers[1]!.dispose();
    expect(f.review(10)).toBeNull();
  });

  it('revokes a pending click on a same-cell change, invalid report, clear, or backward rewrite', () => {
    const f = fixture();
    f.drain();
    f.osc(3, one);
    const original = f.review(4)!;
    f.osc(3, two);
    expect(original.current()).toBe(false);
    expect(f.review(4)?.directoryHint).toBe(two);
    f.osc(5, 'file://bad:host/work');
    expect(f.review(4)?.directoryHint).toBe(two);
    expect(f.review(6)).toBeNull();
    f.osc(8, one);
    const pending = f.review(9)!;
    f.directories.clear();
    expect(pending.current()).toBe(false);
    expect(f.review(0)?.directoryHint).toBe(one);
    f.osc(8, two);
    f.osc(6, one);
    expect(f.review(9)).toBeNull();
    f.osc(10, two);
    expect(f.review(11)?.directoryHint).toBe(two);
    f.rows.set(15, 'old diagnostic');
    f.move(15);
    f.osc(13, one);
    expect(f.review(15)).toBeNull();
    f.osc(15, one);
    expect(f.review(15)).toBeNull();
  });

  it('keeps alternate buffers and stale parser queues out of the active shell', () => {
    const f = fixture();
    expect(f.review(2)).toBeNull();
    f.osc(1, one);
    f.directories.stop();
    f.directories.start();
    f.drain();
    f.osc(1, one);
    expect(f.review(2)).toBeNull();
    f.drain();
    expect(f.writes).toEqual(['', '\x18']);
    expect(f.review(2)?.directoryHint).toBeUndefined();
    f.osc(1, one);
    const live = f.review(2)!;
    f.switchTo('alternate');
    expect(f.review(2)).toBeNull();
    f.osc(1, two);
    f.switchTo('normal');
    expect(live.current()).toBe(false);
    expect(f.review(2)?.directoryHint).toBe(one);
    f.directories.stop();
    expect(f.review(2)).toBeNull();
    f.directories.dispose();
    expect(f.removed).toHaveBeenCalledTimes(5);
    expect(f.markers.every((m) => m.isDisposed)).toBe(true);
  });

  it('re-anchors the current directory after ED 2 without reassigning older scrollback', () => {
    const f = fixture();
    f.drain();
    f.osc(1, one);
    f.buffer.baseY = 8;
    f.osc(4, two);
    const old = f.review(13)!;
    expect(f.erase()).toBe(false);
    f.move(1);
    expect(old.current()).toBe(false);
    expect(f.review(7)?.directoryHint).toBe(one);
    expect(f.review(8)?.directoryHint).toBe(two);
    f.osc(2, one);
    expect(f.review(10)?.directoryHint).toBe(one);
  });

  it('renews long output, limits history, and refuses to guess after eviction', () => {
    const f = fixture();
    f.drain();
    f.osc(1, one);
    for (let row = 2; row < 5200; row++) f.line(row);
    expect(f.markers.length).toBeLessThan(TERMINAL_DIRECTORY_LIMIT);
    f.markers[0]!.dispose();
    expect(f.review(5199)?.directoryHint).toBe(one);
    f.directories.clear();
    for (let row = 0; row < 200; row++) f.osc(row, row % 2 ? two : one);
    expect(f.markers.filter((m) => !m.isDisposed)).toHaveLength(TERMINAL_DIRECTORY_LIMIT);
    expect(f.review(0)).toBeNull();
    expect(f.review(198)?.directoryHint).toBe(one);
    expect(f.review(199)?.directoryHint).toBe(two);
    f.directories.dispose();
    expect(f.markers.every((m) => m.isDisposed)).toBe(true);
  });
});
