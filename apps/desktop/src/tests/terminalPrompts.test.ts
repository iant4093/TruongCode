// @vitest-environment jsdom
import type { Terminal } from '@xterm/xterm';
import { describe, expect, it, vi } from 'vitest';
import { effectiveKeymap } from '../lib/keymap';
import {
  promptBindingFree, promptShortcut, terminalPrompts, TERMINAL_PROMPT_LIMIT,
} from '../lib/terminalPrompts';

function fixture() {
  const host = document.createElement('div');
  const buffer = { type: 'normal', baseY: 40, viewportY: 40, length: 64 };
  let onOsc!: (data: string) => boolean;
  const removed = vi.fn();
  const barrier: (() => void)[] = [];
  let line = 0;
  function marker() {
    const dispose: (() => void)[] = [];
    const item = {
      line, isDisposed: false,
      onDispose(fn: () => void) { dispose.push(fn); },
      dispose() {
        if (item.isDisposed) return;
        item.isDisposed = true;
        item.line = -1;
        for (const fn of dispose) fn();
      },
    };
    return item;
  }
  const markers: ReturnType<typeof marker>[] = [];
  const cells: { render: (el: HTMLElement) => void; cell: HTMLElement }[] = [];
  const scroll = vi.fn((index: number) => { buffer.viewportY = index; });
  const term = {
    buffer: { active: buffer },
    parser: { registerOscHandler(id: number, handler: typeof onOsc) {
      expect(id).toBe(133);
      onOsc = handler;
      return { dispose: removed };
    } },
    write(data: string, next: () => void) { expect(data).toBe(''); barrier.push(next); },
    registerMarker() {
      const item = marker();
      markers.push(item);
      return item;
    },
    registerDecoration({ marker: anchor }: { marker: ReturnType<typeof marker> }) {
      return {
        onRender(render: (el: HTMLElement) => void) {
          const cell = document.createElement('div');
          cell.style.height = '18px';
          cell.style.top = '54px';
          cells.push({ render, cell });
          render(cell);
        },
        onDispose(fn: () => void) { anchor.onDispose(fn); },
      };
    },
    scrollToLine: scroll,
  } as unknown as Terminal;
  const prompts = terminalPrompts(term, host)!;
  const emit = (index: number, ...values: string[]) => {
    line = index;
    for (const value of values) expect(onOsc(value)).toBe(true);
  };
  const drain = () => barrier.shift()!();
  prompts.start();
  drain();
  return { host, prompts, emit, drain, buffer, scroll, markers, removed, cells, term };
}

function renderedFixture() {
  const f = fixture();
  const lines = new Map<number, { text: string; isWrapped: boolean }>();
  const read = vi.fn((text: string, x: number) => ({
    getCode: () => text.charCodeAt(x) || 0,
    getChars: () => text.charAt(x),
    isInvisible: () => 0,
  }));
  const draw = (row: number, text: string, isWrapped = false) => lines.set(row, { text, isWrapped });
  const width = (cols: number) => Object.assign(f.term, { cols });
  width(80);
  Object.assign(f.buffer, {
    getNullCell: () => ({}),
    getLine(y: number) {
      const { text = '', isWrapped = false } = lines.get(y) ?? {};
      return { isWrapped, length: f.term.cols, getCell: (x: number) => read(text, x) };
    },
  });
  return { ...f, draw, width, read };
}

describe('shell-reported prompt navigation', () => {
  it('chooses the nearest valid position above or below, clamps at the bottom and uses live marker lines', () => {
    const { prompts, emit, buffer, scroll, markers } = fixture();
    emit(22, 'A', 'B');
    emit(4, 'A', 'B');
    emit(45, 'A', 'B');
    expect(prompts.jump(1)).toBe(false);
    expect(prompts.jump(-1)).toBe(true);
    expect(buffer.viewportY).toBe(22);
    markers[1]!.line = 3;
    expect(prompts.jump(-1)).toBe(true);
    expect(prompts.jump(-1)).toBe(false);
    expect(prompts.jump(1)).toBe(true);
    expect(prompts.jump(1)).toBe(true);
    expect(scroll.mock.calls).toEqual([[22], [3], [22], [40]]);
    markers[0]!.dispose();
    markers[1]!.dispose();
    expect(prompts.canJump(-1)).toBe(false);
  });

  it('distinguishes a prompt boundary from an unmarked or replaced shell', () => {
    const { buffer, draw, emit, prompts } = renderedFixture();
    expect(prompts.hasPrompt()).toBe(false);
    emit(47, 'A');
    expect(prompts.hasPrompt()).toBe(false);
    draw(47, 'the only prompt');
    emit(47, 'B', 'C', 'D;0');
    expect(prompts.hasPrompt()).toBe(true);
    expect(prompts.canJump(-1)).toBe(false);
    expect(prompts.canJump(1)).toBe(false);
    buffer.type = 'alternate';
    expect(prompts.hasPrompt()).toBe(false);
    buffer.type = 'normal';
    expect(prompts.hasPrompt()).toBe(true);
    draw(47, 'replaced');
    expect(prompts.hasPrompt()).toBe(false);
  });

  it('tracks reported status through reflow and hides alternate buffers without storing prompt strings', () => {
    const { host, emit, prompts, buffer, cells, markers } = fixture();
    emit(3, 'A;cl=m', 'B', 'C', 'D;0');
    emit(6, 'A;aid=42', 'C', 'D;127');
    emit(8, 'A', 'B', 'C', 'D');
    expect(Array.from(host.children, (el) => el.getAttribute('data-result'))).toEqual(['ok', 'failed', 'done']);
    expect(host.children[1]?.getAttribute('aria-label')).toMatch(/^Shell reported exit code 127 after /);
    expect(host.innerHTML).not.toContain('aid=42');
    expect(host.children[1]?.getAttribute('role')).toBe('img');
    const { cell, render } = cells[0]!;
    cell.style.top = '18px';
    render(cell);
    expect(host.querySelector<HTMLElement>('[data-result=ok]')?.style.top).toBe('18px');
    buffer.type = 'alternate';
    render(cell);
    expect(host.querySelector('[data-result=ok]')).toBeNull();
    emit(37, 'A', 'B', 'C', 'D;0');
    expect(prompts.jump(-1)).toBe(false);
    buffer.type = 'normal';
    render(cell);
    expect(markers.length).toBe(3);
    expect(prompts.jump(-1)).toBe(true);
    expect(buffer.viewportY).toBe(8);
    cell.style.display = 'none';
    render(cell);
    expect(host.querySelector('[data-result=ok]')).toBeNull();
    prompts.dispose();
    expect(host.childElementCount).toBe(0);
  });

  it('retires a redrawn result without disposing a new prompt on the same row', async () => {
    const { host, draw, emit, prompts, markers, cells } = renderedFixture();
    draw(8, 'private command');
    emit(8, 'A', 'B', 'C', 'D;0');
    expect(host.innerHTML).not.toContain('private');
    expect(prompts.canJump(-1)).toBe(true);
    draw(8, 'unrelated text');
    const { cell, render } = cells[0]!;
    render(cell);
    expect(host.childElementCount).toBe(0);
    expect(prompts.canJump(-1)).toBe(false);
    emit(8, 'A', 'C', 'D;1');
    await Promise.resolve();
    render(cell);
    expect(markers[0]?.isDisposed).toBe(true);
    expect(markers[1]?.isDisposed).toBe(false);
    expect(host.childElementCount).toBe(1);
    expect(host.firstElementChild?.getAttribute('data-result')).toBe('failed');
    expect(prompts.jump(-1)).toBe(true);
  });

  it('rechecks unseen rows when jumping and leaves the editable prompt alone', async () => {
    const { host, draw, emit, prompts, markers, scroll } = renderedFixture();
    draw(3, 'typing');
    emit(3, 'A', 'B');
    draw(3, 'now edited');
    draw(20, 'previous command');
    emit(20, 'A', 'B', 'C', 'D;1');
    draw(20, 'different output');
    expect(prompts.jump(-1)).toBe(true);
    expect(scroll.mock.calls).toEqual([[3]]);
    expect(prompts.canJump(1)).toBe(false);
    await Promise.resolve();
    expect(markers[1]?.isDisposed).toBe(true);
    expect(host.childElementCount).toBe(0);
  });

  it('preserves the same result through soft wraps and detects a changed continuation', () => {
    const { host, draw, width, emit, prompts, markers, cells } = renderedFixture();
    draw(6, 'one two three');
    emit(6, 'A', 'C', 'D;0');
    width(8);
    markers[0]!.line = 11;
    draw(11, 'one two ');
    draw(12, 'three', true);
    const { cell, render } = cells[0]!;
    render(cell);
    expect(host.childElementCount).toBe(1);
    expect(prompts.canJump(-1)).toBe(true);
    draw(12, 'other', true);
    render(cell);
    expect(host.childElementCount).toBe(0);
    expect(prompts.canJump(-1)).toBe(false);
  });

  it('bounds the rendered check and ignores hidden or alternate decorations', () => {
    const { buffer, read, draw, emit, cells } = renderedFixture();
    for (let i = 0; i < 50; i++) draw(i, 'x'.repeat(80), i > 0);
    emit(0, 'A', 'C', 'D;0');
    const { cell, render } = cells[0]!;
    read.mockClear();
    render(cell);
    expect(read.mock.calls.length).toBeGreaterThan(0);
    expect(read.mock.calls.length).toBeLessThanOrEqual(512);
    read.mockClear();
    cell.style.display = 'none';
    render(cell);
    cell.style.display = '';
    buffer.type = 'alternate';
    render(cell);
    expect(read).not.toHaveBeenCalled();
  });

  it('requires a matching sequence and ignores malformed, orphaned and oversized status reports', () => {
    const { host, emit, prompts } = fixture();
    emit(1, 'B', 'C', 'D;0');
    emit(2, 'A;echo private', 'B', 'C', 'D;0');
    emit(3, 'A;' + 'x'.repeat(9000), 'B', 'C', 'D;0');
    emit(4, 'A', 'D;0');
    expect(prompts.canJump(-1)).toBe(false);
    for (const invalid of ['D;0;fake', 'D;1\r', 'D;4294967296', 'D;private', 'E;unknown', 'D;0'.repeat(100)]) {
      emit(5, 'A', 'B', 'C', invalid, 'D;0');
    }
    expect(host.childElementCount).toBe(0);
    emit(6, 'A', 'B', 'C', 'D;-1', 'D;0');
    expect(host.childElementCount).toBe(1);
    expect(host.firstElementChild?.getAttribute('data-result')).toBe('failed');
  });

  it('bounds every terminal independently and releases decorations after scrollback trim, reset or restart', () => {
    const { host, prompts, emit, markers, removed, drain } = fixture();
    const peer = fixture();
    for (let i = 0; i < TERMINAL_PROMPT_LIMIT + 7; i++) emit(i, 'A', 'B', 'C', 'D;0');
    expect(markers.filter((item) => item.isDisposed)).toHaveLength(7);
    expect(host.childElementCount).toBe(TERMINAL_PROMPT_LIMIT);
    expect(peer.host.childElementCount).toBe(0);
    emit(9, 'A', 'B');
    expect(host.childElementCount).toBe(TERMINAL_PROMPT_LIMIT - 1);
    prompts.start();
    prompts.start();
    drain();
    emit(4, 'A', 'B', 'C', 'D;0');
    expect(host.childElementCount).toBe(0);
    expect(prompts.jump(-1)).toBe(false);
    drain();
    emit(4, 'A', 'B', 'C', 'D;0');
    expect(host.childElementCount).toBe(1);
    markers.at(-1)!.dispose();
    expect(host.childElementCount).toBe(0);
    prompts.stop();
    emit(8, 'A', 'B', 'C', 'D;1');
    expect(prompts.jump(-1)).toBe(false);
    prompts.dispose();
    expect(removed).toHaveBeenCalledOnce();
    peer.prompts.dispose();
  });

  it.each([true, false])('uses only unclaimed platform chords and leaves composition alone (mac %s)', (mac) => {
    const key = (extra: KeyboardEventInit = {}) => new KeyboardEvent('keydown', {
      ctrlKey: !mac, metaKey: mac, key: 'ArrowUp', cancelable: true, ...extra,
    });
    const defaults = effectiveKeymap({}, mac);
    expect(promptShortcut(key(), mac, defaults)).toBe(-1);
    expect(promptShortcut(key({ key: 'ArrowDown' }), mac, defaults)).toBe(1);
    const leader = effectiveKeymap({ terminalLeader: ['F2'] }, mac);
    expect(promptBindingFree(-1, leader)).toBe(mac);
    expect(promptShortcut(key(), mac, leader)).toBe(mac ? -1 : null);
    expect(promptShortcut(key({ key: 'ArrowDown' }), mac, leader)).toBe(mac ? 1 : null);
    const custom = effectiveKeymap({ toggleTerminal: ['Mod+ArrowUp'] }, mac);
    expect(promptBindingFree(-1, custom)).toBe(false);
    expect(promptShortcut(key(), mac, custom)).toBeNull();
    expect(promptShortcut(key({ key: 'ArrowDown' }), mac, custom)).toBe(1);
    for (const init of [
      { isComposing: true }, { shiftKey: true }, { altKey: true }, { ctrlKey: mac, metaKey: !mac },
      { key: 'ArrowLeft' }, { key: 'Process' }, { keyCode: 229 }, { metaKey: true, ctrlKey: true },
    ]) expect(promptShortcut(key(init), mac, defaults)).toBeNull();
    const consumed = key();
    consumed.preventDefault();
    expect(promptShortcut(consumed, mac, defaults)).toBeNull();
  });
});
