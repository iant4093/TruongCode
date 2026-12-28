// @vitest-environment jsdom
import type { Terminal } from '@xterm/xterm';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { needsTerminalPaste, terminalPaste, TERMINAL_INPUT_LIMIT } from '../lib/terminalPaste';
import { terminalTextInput } from '../lib/terminalTextInput';

function fixture() {
  const host = document.createElement('div');
  const area = document.createElement('textarea');
  host.append(area);
  const off = vi.fn();
  let key!: Parameters<Terminal['onKey']>[0];
  const sent: string[] = [];
  const reviewed: string[] = [];
  let generation = 0;
  let bracketed = false;
  const term = {
    textarea: area,
    input: emit,
    onKey(fn: typeof key) {
      key = fn;
      return { dispose: off };
    },
  };
  let guard: ReturnType<typeof terminalTextInput>;
  function emit(data: string) {
    const input = guard ? guard.toShell(data) : data;
    if (input !== undefined) sent.push(input);
  }
  // Reproduce xterm's input capture and deferred textarea reads. Install
  // first so the callbacks run in the same order as a mounted terminal.
  area.addEventListener('input', (event) => {
    const { data, inputType } = event as InputEvent;
    if (data && inputType === 'insertText') emit(data);
  }, true);
  let start = 0;
  area.addEventListener('compositionstart', () => { start = area.value.length; });
  area.addEventListener('compositionend', () => {
    const offset = start;
    window.setTimeout(() => emit(area.value.slice(offset)), 0);
  });
  guard = terminalTextInput(term, host, () => {
    const captured = generation;
    return () => captured === generation;
  }, (text) => {
    reviewed.push(text);
    const result = terminalPaste(text, bracketed);
    if (result.kind === 'send' && result.text) {
      emit(bracketed ? '\x1b[200~' + result.text + '\x1b[201~' : result.text);
    }
  });
  return {
    sent, reviewed, area, off, emit,
    dispose: () => guard?.dispose(),
    changeOwner: () => generation++,
    bracket: () => { bracketed = true; },
    start: () => area.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })),
    end: (data: string) => area.dispatchEvent(new CompositionEvent('compositionend', { data, bubbles: true })),
    input(data: string) {
      area.dispatchEvent(new InputEvent('input', { inputType: 'insertText', data, bubbles: true }));
    },
    shiftEnter(prevented = false) {
      const domEvent = new KeyboardEvent('keydown', {
        key: 'Enter', keyCode: 13, shiftKey: true, bubbles: true, cancelable: true,
      });
      if (prevented) domEvent.preventDefault();
      area.dispatchEvent(domEvent);
      if (!guard?.armShiftEnter(domEvent)) return;
      return (sequence = '\r', data = sequence) => {
        key({ key: sequence, domEvent });
        emit(data);
      };
    },
    killLine() {
      const domEvent = new KeyboardEvent('keydown', {
        key: 'Backspace', keyCode: 8, metaKey: true, bubbles: true, cancelable: true,
      });
      area.dispatchEvent(domEvent);
      if (!guard?.armKillLine(domEvent)) return;
      return (sequence: string, data = sequence) => {
        key({ key: sequence, domEvent });
        emit(data);
      };
    },
    shellF6() {
      const domEvent = new KeyboardEvent('keydown', {
        key: 'F6', keyCode: 117, ctrlKey: true, bubbles: true, cancelable: true,
      });
      area.dispatchEvent(domEvent);
      if (!guard?.armShellF6(domEvent)) return;
      return (sequence: string, data = sequence) => {
        key({ key: sequence, domEvent });
        emit(data);
      };
    },
    press(keyCode: number, data?: string) {
      const domEvent = new KeyboardEvent('keydown', { keyCode, bubbles: true, cancelable: true });
      area.dispatchEvent(domEvent);
      if (data) {
        key({ key: data, domEvent });
        emit(data);
      }
      return domEvent.defaultPrevented;
    },
  };
}

describe('terminal text insertion', () => {
  beforeEach(() => { vi.useFakeTimers(); });
  afterEach(() => { vi.useRealTimers(); });

  it('translates only an exact legacy Shift+Enter key and data pair, once', () => {
    const t = fixture();
    const press = t.shiftEnter();
    t.emit('\r'); // A report without the matching key is never translated.
    press?.();
    t.shiftEnter()?.('\x1b[13;2u');
    t.shiftEnter()?.('\x1b[13;2u', '\r');
    t.shiftEnter()?.('\r', '\x1b[27;2;13~');
    t.shiftEnter()?.('\x1b\r');
    t.emit('\x1b[200~paste\r\x1b[201~');
    t.press(13, '\r');
    expect(t.sent).toEqual([
      '\r', '\x1b\r', '\x1b[13;2u', '\r', '\x1b[27;2;13~', '\x1b\r', '\x1b[200~paste\r\x1b[201~', '\r',
    ]);
    expect(t.reviewed).toEqual([]);
  });

  it('maps only the armed DEL to Ctrl+U, preserving an enhanced encoding and dropping stale events', () => {
    const t = fixture();
    t.killLine()?.('\x7f');
    t.killLine()?.('\x1b[127;9u');
    t.killLine()?.('\x7f', '\b');
    t.killLine()?.('\x1b[127;9u', '\x7f');
    t.emit('\x7f');
    const late = t.killLine();
    t.changeOwner();
    late?.('\x7f');
    expect(t.sent).toEqual(['\x15', '\x1b[127;9u', '\b', '\x7f', '\x7f']);
    t.dispose();
  });

  it('delivers only the exact legacy Ctrl+F6 sequence as F6 to the same owner', () => {
    const t = fixture();
    t.shellF6()?.('\x1b[17;5~');
    t.shellF6()?.('\x1b[17;5:2~');
    t.shellF6()?.('\x1b[17;5~', '\x1b[17;6~');
    t.emit('\x1b[17;5~');
    const delayed = t.shellF6();
    t.changeOwner();
    delayed?.('\x1b[17;5~');
    expect(t.sent).toEqual(['\x1b[17~', '\x1b[17;5:2~', '\x1b[17;6~', '\x1b[17;5~']);
    expect(t.reviewed).toEqual([]);
  });

  it('refuses a suppressed return, stale owner or the key that triggered preedit review', () => {
    const t = fixture();
    expect(t.shiftEnter(true)).toBeUndefined();
    const pending = t.shiftEnter();
    t.changeOwner();
    pending?.();
    t.start();
    t.area.value += 'line\nline';
    t.shiftEnter()?.();
    t.emit('line\nline');
    vi.runAllTimers();
    expect(t.sent).toEqual([]);
    expect(t.reviewed).toEqual(['line\nline']);
    t.shiftEnter()?.();
    expect(t.sent).toEqual(['\x1b\r']);
  });

  it('preserves plain text and emoji clusters, but reviews hidden or executable input', () => {
    for (const text of ['café', 'かな', '한글', '好', 'e\u0301', '🚀', '🏳️‍🌈', '👩🏾‍💻', '❤️']) {
      expect(needsTerminalPaste(text), text).toBe(false);
    }
    for (const text of ['\r', '\n', '\t', 'cmd\u200d', 'foo\u200bbar', '🚀\u202e', 'a\ufe0f',
      '\x00', '\x1b[201~', '\x7f', '\u009b201~', '\udfff']) {
      expect(needsTerminalPaste(text)).toBe(true);
    }
  });

  it('intercepts direct insertion before the textarea and returns shortened input only once', () => {
    const t = fixture();
    for (const value of ['字', 'a\nb', 'x\r\n', 'y\u200bz', 'bad\x1b[201~', '\x03', '🚀']) t.input(value);
    expect(t.reviewed).toEqual(['a\nb', 'x\r\n', 'y\u200bz', 'bad\x1b[201~', '\x03']);
    expect(t.sent).toEqual(['字', 'x', '🚀']);
  });

  it.each([true, false])('blocks split browser input as one commit, cancelable=%s', (cancelable) => {
    const t = fixture();
    for (const data of ['first\nsecond', 'bad\x1b[201~\nsecond', 'trim\n']) {
      const event = new InputEvent('beforeinput', { inputType: 'insertText', data, cancelable, bubbles: true });
      t.area.dispatchEvent(event);
      expect(event.defaultPrevented).toBe(cancelable);
      // A non-cancelable WebView can deliver partial inserts anyway.
      if (!cancelable) {
        t.area.value += data;
        for (const part of data.split('\n')) t.input(part);
      }
      vi.runAllTimers();
    }
    expect(t.reviewed).toEqual(['first\nsecond', 'bad\x1b[201~\nsecond', 'trim\n']);
    expect(t.sent).toEqual(['trim']);
  });

  it('collects split WebKit lines before sending anything and rejects a late control byte', () => {
    const t = fixture();
    t.area.value = 'prefix';
    const insert = (data: string | null) => t.area.dispatchEvent(new InputEvent('beforeinput', {
      inputType: data === null ? 'insertParagraph' : 'insertText', data, cancelable: true, bubbles: true,
    }));
    for (const piece of ['first', null, 'second']) expect(insert(piece)).toBe(false);
    expect(t.sent).toEqual([]);
    vi.runAllTimers();
    for (const piece of ['first', null, '\x1b[201~']) insert(piece);
    vi.runAllTimers();
    expect(t.reviewed).toEqual(['first\nsecond', 'first\n\x1b[201~']);
    expect(t.sent).toEqual([]);
    insert('普通');
    vi.runAllTimers();
    expect(t.sent).toEqual(['普通']);
    insert('old');
    t.changeOwner();
    vi.runAllTimers();
    expect(t.sent).toEqual(['普通']);
  });

  it('caps split input without sending a prefix and disposes a pending batch', () => {
    const t = fixture();
    const insert = (data: string) => t.area.dispatchEvent(new InputEvent('beforeinput', {
      inputType: 'insertText', data, cancelable: true, bubbles: true,
    }));
    insert('x'.repeat(TERMINAL_INPUT_LIMIT));
    insert('overflow\n');
    vi.runAllTimers();
    expect(t.reviewed).toHaveLength(1);
    expect(t.reviewed[0].length).toBe(TERMINAL_INPUT_LIMIT + 1);
    expect(t.sent).toEqual([]);
    insert('discard on dispose');
    t.dispose();
    vi.runAllTimers();
    expect(t.sent).toEqual([]);
  });

  it('leaves a physical key and its normal beforeinput echo to xterm', () => {
    const t = fixture();
    t.press(66, 'B');
    const echo = new InputEvent('beforeinput', {
      inputType: 'insertText', data: 'B', cancelable: true, bubbles: true,
    });
    t.area.dispatchEvent(echo);
    t.area.dispatchEvent(new KeyboardEvent('keyup', { keyCode: 66 }));
    vi.runAllTimers();
    expect(echo.defaultPrevented).toBe(false);
    expect(t.reviewed).toEqual([]);
    expect(t.sent).toEqual(['B']);
  });

  it.each(['before', 'after'])('reads actual composition once when insertText arrives %s compositionend', (order) => {
    const t = fixture();
    t.area.value = 'previous';
    for (const value of ['繁體', 'x\ny', 'x\n', 'a\x1b[201~', '한글']) {
      t.start();
      t.area.value += value;
      if (order === 'before') t.input(value);
      t.end('outdated preedit');
      if (order === 'after') t.input(value);
      vi.runAllTimers();
    }
    expect(t.reviewed).toEqual(['x\ny', 'x\n', 'a\x1b[201~']);
    expect(t.sent).toEqual(['繁體', 'x', '한글']);
  });

  it('uses the guarded bracketed route and never emits a forged end delimiter', () => {
    const t = fixture();
    t.bracket();
    for (const value of ['first\nsecond\n', 'x\x1b[201~\ny', 'x\u009b201~\ny', 'x\u202ey']) {
      t.start();
      t.end('unreliable');
      t.area.value += value;
      t.input(value);
      vi.runAllTimers();
    }
    expect(t.reviewed).toHaveLength(4);
    expect(t.sent).toEqual(['\x1b[200~first\rsecond\r\x1b[201~']);
  });

  it('catches process-key deltas including replacements without interpreting device reports or keys as text', () => {
    const t = fixture();
    t.area.value = 'old';
    t.press(229);
    t.area.value = 'aold\nb';
    t.emit('\x1b[4;2R');
    t.emit('a\nb');
    vi.runAllTimers();
    t.start();
    t.area.value += '候補';
    t.press(229);
    t.end('候補');
    vi.runAllTimers();
    t.press(13, '\r');
    t.press(38, '\x1b[A');
    t.press(67, '\x03');
    expect(t.sent).toEqual(['\x1b[4;2R', '候補', '\r', '\x1b[A', '\x03']);
    expect(t.reviewed).toEqual(['a\nb']);
  });

  it('swallows the Enter that flushed unsafe preedit while preserving the next real key', () => {
    const t = fixture();
    for (const text of ['a\nb', 'bad\x1b[201~', 'safe\n']) {
      t.start();
      t.area.value += text;
      expect(t.press(13, '\r')).toBe(true);
      t.emit(text);
      vi.runAllTimers();
    }
    expect(t.reviewed).toEqual(['a\nb', 'bad\x1b[201~', 'safe\n']);
    expect(t.sent).toEqual(['safe']);
    expect(t.press(13, '\r')).toBe(false);
    expect(t.sent).toEqual(['safe', '\r']);
  });

  it('discards delayed input after a shell change and removes listeners and timers on disposal', () => {
    const t = fixture();
    for (const value of ['safe', 'a\nb']) {
      t.start();
      t.area.value += value;
      t.end(value);
      t.changeOwner();
      vi.runAllTimers();
    }
    expect(t.sent).toEqual([]);
    expect(t.reviewed).toEqual([]);
    t.press(229);
    t.dispose();
    expect(t.off).toHaveBeenCalledOnce();
    expect(vi.getTimerCount()).toBe(0);
    t.input('later\n');
    expect(t.reviewed).toEqual([]);
  });
});
