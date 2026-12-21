import type { Terminal } from '@xterm/xterm';

// Matches the native terminal_write limit. xterm adds two six-byte escape
// sequences around a bracketed paste.
export const TERMINAL_INPUT_LIMIT = 1024 * 1024;
const TOO_LONG = 'Paste exceeds the 1 MiB terminal limit. No input was sent.';
const UNSAFE = /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\ud800-\udfff]/u;
const HIDDEN = /[\p{Default_Ignorable_Code_Point}\p{Bidi_Control}\p{Zl}\p{Zp}\u00a0\u2000-\u200a\u202f\u205f\u2800\u3000]/u;

// Text insertions from an input method can contain the same control bytes
// and invisible characters as clipboard text. Plain typing stays in xterm.
const EMOJI = /^\p{Extended_Pictographic}\ufe0f?\p{Emoji_Modifier}?(?:\u200d\p{Extended_Pictographic}\ufe0f?\p{Emoji_Modifier}?)*$/u;
export function needsTerminalPaste(text: string): boolean {
  return text.length > TERMINAL_INPUT_LIMIT / 4 || /[\t\r\n]/u.test(text) ||
    UNSAFE.test(text) || (HIDDEN.test(text) && !EMOJI.test(text));
}

export interface PasteReview {
  kind: 'review';
  text: string;
  preview: string;
  bytes: number;
  breaks: number;
  removedBreak: boolean;
  hidden: boolean;
  tabs: boolean;
  bracketed: boolean;
}

export type TerminalPaste = PasteReview | { kind: 'send'; text: string } | { kind: 'block'; message: string };

export function bracketedPaste(term: Terminal): boolean {
  return term.modes?.bracketedPasteMode === true && term.options.ignoreBracketedPasteMode !== true;
}

// Keep every character visible, including the end of long lines. Literal
// marker glyphs are escaped too, so they cannot imitate a hidden character.
function preview(text: string): string {
  const special = new RegExp('[\\r\\t↵⇥⟦⟧]|' + HIDDEN.source, 'gu');
  return text.replace(special, (ch) => {
    if (ch === '\r') return '↵\n';
    if (ch === '\t') return '⇥';
    return '⟦U+' + ch.codePointAt(0)!.toString(16).toUpperCase().padStart(4, '0') + '⟧';
  });
}

/** Judge exactly what xterm will send. Never deliver an executable prefix,
 * terminal control input, or a sequence that could close a paste early. */
export function terminalPaste(raw: string, bracketed: boolean): TerminalPaste {
  if (raw.length > TERMINAL_INPUT_LIMIT) return { kind: 'block', message: TOO_LONG };
  if (UNSAFE.test(raw)) return {
    kind: 'block',
    message: 'Paste blocked. Copy plain text without terminal control characters.',
  };
  const normalized = raw.replace(/\r?\n/g, '\r');
  const removedBreak = !bracketed && normalized.endsWith('\r');
  const text = removedBreak ? normalized.slice(0, -1) : normalized;
  const bytes = new TextEncoder().encode(text).length;
  if (bytes + (bracketed ? 12 : 0) > TERMINAL_INPUT_LIMIT) return { kind: 'block', message: TOO_LONG };
  const hidden = HIDDEN.test(text);
  const tabs = text.includes('\t');
  if (!hidden && (bracketed || (!tabs && !text.includes('\r')))) return { kind: 'send', text };
  // Don't truncate a command before asking the user to approve it.
  if (bytes > 64 * 1024) return {
    kind: 'block', message: 'Paste requires review. Copy 64 KiB or less at a time. No input was sent.',
  };
  let breaks = 0;
  for (const ch of text) if (ch === '\r') breaks++;
  return { kind: 'review', text, bytes, preview: preview(text), breaks, removedBreak, hidden, tabs, bracketed };
}
