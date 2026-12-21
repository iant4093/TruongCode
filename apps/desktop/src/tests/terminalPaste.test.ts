import { describe, expect, it } from 'vitest';
import type { Terminal } from '@xterm/xterm';
import { bracketedPaste, terminalPaste, TERMINAL_INPUT_LIMIT } from '../lib/terminalPaste';

describe('terminal paste protection', () => {
  it('removes one final unbracketed Enter without changing indentation or whitespace', () => {
    for (const ending of ['', '\n', '\r', '\r\n']) {
      expect(terminalPaste('  echo ok ' + ending, false)).toEqual({ kind: 'send', text: '  echo ok ' });
      expect(terminalPaste(ending, false)).toEqual({ kind: 'send', text: '' });
    }
  });

  it('shows every remaining Enter and shell-completion tab before an unbracketed paste', () => {
    expect(terminalPaste('a\r\n\tb\nc\r\n\r\n', false)).toEqual({
      kind: 'review', text: 'a\r\tb\rc\r', preview: 'a↵\n⇥b↵\nc↵\n', bytes: 7,
      breaks: 3, removedBreak: true, hidden: false, tabs: true, bracketed: false,
    });
    expect(terminalPaste('a\tb', false)).toMatchObject({ kind: 'review', tabs: true });
    expect(terminalPaste('echo one\recho two', false)).toMatchObject({ kind: 'review', breaks: 1 });
  });

  it('preserves normal bracketed paste and honors the xterm opt-out', () => {
    expect(terminalPaste('one\r\ntwo\n\tthree\n', true)).toEqual({ kind: 'send', text: 'one\rtwo\r\tthree\r' });
    const term = { modes: { bracketedPasteMode: true }, options: {} } as Terminal;
    expect(bracketedPaste(term)).toBe(true);
    term.options.ignoreBracketedPasteMode = true;
    expect(bracketedPaste(term)).toBe(false);
  });

  it('refuses escapes, injected bracket delimiters and control inputs even in bracketed mode', () => {
    for (const bracketed of [true, false]) {
      for (const payload of ['\x1b[201~', '\u009b201~', '\x1b[200~', '\x1b[0201~', '\x00', '\x7f',
        '\x03', '\x04', '\x08', '\x0b', '\x1a', '\u0085', '\ud800']) {
        const decision = terminalPaste('private' + payload + 'command\n', bracketed);
        expect(decision.kind).toBe('block');
        expect(JSON.stringify(decision)).not.toContain('private');
      }
    }
  });

  it('renders hidden characters and literal preview markers distinctly without changing the payload', () => {
    const text = 'a\u200b\u202e\ufeff\u2028\u00a0↵⇥⟦U+0000⟧x';
    for (const bracketed of [true, false]) {
      expect(terminalPaste(text, bracketed)).toMatchObject({
        kind: 'review', text, hidden: true, bracketed,
        preview: 'a⟦U+200B⟧⟦U+202E⟧⟦U+FEFF⟧⟦U+2028⟧⟦U+00A0⟧⟦U+21B5⟧⟦U+21E5⟧⟦U+27E6⟧U+0000⟦U+27E7⟧x',
      });
    }
  });

  it('accounts for UTF-8 and both bracket wrappers, and never approves an omitted tail', () => {
    const full = 'é'.repeat(TERMINAL_INPUT_LIMIT / 2);
    expect(terminalPaste(full, false).kind).toBe('send');
    expect(terminalPaste(full + 'x', false).kind).toBe('block');
    expect(terminalPaste(full, true).kind).toBe('block');
    expect(terminalPaste(full.slice(6), true).kind).toBe('send');
    expect(terminalPaste('x'.repeat(65_536) + '\nrun', false).kind).toBe('block');
  });
});
