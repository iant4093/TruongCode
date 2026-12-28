import type { Terminal } from '@xterm/xterm';
import { needsTerminalPaste, TERMINAL_INPUT_LIMIT } from './terminalPaste';

interface Commit {
  start: number;
  current: () => boolean;
  composing: boolean;
  handled: boolean;
  emitted?: boolean;
}

// xterm commits a substring of the textarea or, for process key 229,
// removes the previous value from the new one. Match either without
// retaining a second copy of what the user was typing.
function inserted(value: string, start: number, data: string): boolean {
  if (value.includes(data)) return true;
  if (value.length !== start + data.length) return false;
  let common = 0;
  while (common < data.length && data[common] === value[common]) common++;
  return value.endsWith(data.slice(common));
}

/** xterm receives plain insertText synchronously, but reads composition and
 * process-key commits back from its textarea in a later task. Keep terminal
 * keys, mouse reports and device responses out of the browser text path. */
export function terminalTextInput(
  term: Pick<Terminal, 'textarea' | 'onKey' | 'input'>,
  host: HTMLElement,
  capture: () => (sentPreedit?: boolean) => boolean,
  review: (text: string) => void,
) {
  const area = term.textarea;
  if (!area) return;
  const listeners = new AbortController();
  const { signal } = listeners;
  let commit: Commit | undefined;
  let cleanup: number | undefined;
  let forwarding = false;
  let blockedKey: KeyboardEvent | undefined;
  let directKey: KeyboardEvent | undefined;
  const modifiedKeys = new WeakMap<KeyboardEvent, { current: () => boolean; legacy: string; send: string }>();
  let legacyKey = false;
  let typed = false;
  let insertion: { current: () => boolean; text: string; timer: number } | undefined;
  const keys = term.onKey(({ domEvent, key }) => {
    directKey = domEvent;
    legacyKey = modifiedKeys.get(domEvent)?.legacy === key;
    typed = true;
  });
  area.addEventListener('keyup', () => { typed = false; }, { signal });
  area.addEventListener('blur', () => { typed = false; }, { signal });

  function guard(text: string) {
    if (commit) {
      if (commit.handled) return;
      commit.handled = true;
      if (!commit.current()) return;
    }
    // An approved, possibly shortened or bracketed paste synchronously
    // re-enters onData. It must be sent exactly once.
    forwarding = true;
    try {
      review(text);
    } finally {
      forwarding = false;
    }
  }

  function begin(start: number, composing: boolean) {
    window.clearTimeout(cleanup);
    commit = { start, current: capture(), composing, handled: false };
    return commit;
  }

  // Registered after xterm's own textarea listeners, so its deferred read
  // runs first. A newer preedit always owns its own lifetime.
  function finish(target: Commit) {
    target.composing = false;
    window.clearTimeout(cleanup);
    cleanup = window.setTimeout(() => {
      if (commit === target) {
        commit = undefined;
        blockedKey = undefined;
      }
    }, 0);
  }

  function flushInsertion(): boolean {
    if (!insertion) return false;
    const { current, text, timer } = insertion;
    insertion = undefined;
    window.clearTimeout(timer);
    if (!current()) return true;
    if (needsTerminalPaste(text)) {
      guard(text);
      return true;
    }
    term.input(text, true);
    return false;
  }

  host.addEventListener('compositionstart', (event) => {
    if (event.target !== area) return;
    flushInsertion();
    begin(area.value.length, true);
  }, { capture: true, signal });
  area.addEventListener('compositionend', () => finish(commit ?? begin(0, false)), { signal });
  area.addEventListener('keydown', (event) => {
    // A process key without a preedit can also commit a textarea delta.
    if (event.keyCode === 229 && !commit?.composing) finish(begin(area.value.length, false));
  }, { signal });

  host.addEventListener('beforeinput', (event) => {
    // WebKit may split one dictation into insertText, insertParagraph,
    // insertText in the same task. Buffer only unkeyed input and keep one
    // excess character to reject an oversized insertion as a whole.
    if (event.target !== area || event.defaultPrevented || event.isComposing || commit) return;
    const line = event.inputType === 'insertParagraph' || event.inputType === 'insertLineBreak';
    const text = line ? '\n' : event.inputType === 'insertText' ? event.data : null;
    if (!text || (typed && (line || !needsTerminalPaste(text)))) return;
    event.preventDefault();
    event.stopPropagation();
    insertion ??= { current: capture(), text: '', timer: window.setTimeout(flushInsertion, 0) };
    const remaining = TERMINAL_INPUT_LIMIT + 1 - insertion.text.length;
    if (remaining > 0) insertion.text += text.slice(0, remaining);
  }, { capture: true, signal });

  host.addEventListener('input', (event) => {
    const input = event as InputEvent;
    if (event.target !== area || input.inputType !== 'insertText') return;
    if (insertion || (commit && (commit.handled || area.value.length !== commit.start))) {
      // Some WebViews send both an insertion and a composition commit.
      // xterm reads the actual committed characters from the textarea.
      event.stopPropagation();
      return;
    }
    if (!input.data || !needsTerminalPaste(input.data)) return;
    event.stopPropagation();
    event.preventDefault();
    guard(input.data);
  }, { capture: true, signal });

  host.addEventListener('keydown', (event) => {
    if (event.target !== area) return;
    if (flushInsertion()) {
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    blockedKey = undefined;
    if (!commit || [16, 17, 18, 20, 229].includes(event.keyCode)) return;
    // A physical key (often Enter) can flush preedit synchronously, before
    // xterm has updated the end offset. Review the entire value and swallow
    // that same key so it cannot run a blocked or stripped command.
    const text = area.value.slice(commit.start);
    if (!needsTerminalPaste(text)) return;
    blockedKey = event;
    event.preventDefault();
    finish(commit);
    guard(text);
  }, { capture: true, signal });

  // Let xterm finalize any preedit and choose its keyboard encoding first.
  // A prevented key used to flush a guarded commit must still settle that
  // composition, but cannot supply input of its own.
  function arm(event: KeyboardEvent, legacy: string, send: string): boolean {
    if (event === blockedKey) return true;
    if (event.defaultPrevented) return false;
    // xterm may synchronously emit one clean preedit between keydown and
    // onKey. Only that exact commit can account for a change of revision.
    const preedit = commit?.emitted ? undefined : commit;
    const valid = !preedit || preedit.current();
    const current = capture();
    modifiedKeys.set(event, { current: () => valid && !preedit?.handled && current(preedit?.emitted), legacy, send });
    return true;
  }

  return {
    armShiftEnter: (event: KeyboardEvent) => arm(event, '\r', '\x1b\r'),
    armKillLine: (event: KeyboardEvent) => arm(event, '\x7f', '\x15'),
    armShellF6: (event: KeyboardEvent) => arm(event, '\x1b[17;5~', '\x1b[17~'),
    toShell(data: string): string | undefined {
      if (forwarding) return data;
      if (directKey) {
        const event = directKey;
        directKey = undefined;
        if (event === blockedKey) return;
        const mapped = modifiedKeys.get(event);
        if (!mapped) return data;
        modifiedKeys.delete(event);
        if (!mapped.current()) return;
        // Leave a native modified-key sequence (e.g. CSI u) or ordinary
        // paste intact unless the exact legacy key and data pair matched.
        return legacyKey && data === mapped.legacy ? mapped.send : data;
      }
      if (!data) return;
      if (!commit || !inserted(area.value, commit.start, data)) return data;
      if (commit.composing) finish(commit);
      if (commit.handled || !commit.current()) return;
      if (!needsTerminalPaste(data)) {
        commit.emitted = true;
        return data;
      }
      guard(data);
    },
    dispose() {
      listeners.abort();
      keys.dispose();
      window.clearTimeout(insertion?.timer);
      insertion = undefined;
      window.clearTimeout(cleanup);
      commit = undefined;
    },
  };
}
