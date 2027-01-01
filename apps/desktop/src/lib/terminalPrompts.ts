import type { IMarker, Terminal } from '@xterm/xterm';
import type { EffectiveKeymap } from './keymap';

// A tracker belongs to one xterm, with a new generation for each PTY.
// It holds only line anchors, timing and numeric results. Never capture
// OSC command text or use a shell-reported status to authorize anything.
export const TERMINAL_PROMPT_LIMIT = 128;
type Direction = -1 | 1;
type Anchor = { marker: IMarker; ready: boolean; started?: number; stamp?: number };

export interface TerminalPrompts {
  start(): void;
  stop(): void;
  dispose(): void;
  hasPrompt(): boolean;
  canJump(direction: Direction): boolean;
  jump(direction: Direction): boolean;
}

export function promptBindingFree(direction: Direction, keymap?: EffectiveKeymap): boolean {
  // A non-Mac leader leaves the direct Ctrl+Arrow chords with the shell.
  if (keymap && !keymap.isMac && keymap.bindings.terminalLeader.length) return false;
  return !keymap?.byChord[direction === -1 ? 'Mod+ArrowUp' : 'Mod+ArrowDown'];
}

export function promptShortcut(event: KeyboardEvent, mac: boolean, keymap?: EffectiveKeymap): Direction | null {
  if (event.type !== 'keydown' || event.defaultPrevented || event.isComposing || event.keyCode === 229 ||
      event.altKey || event.shiftKey || event.getModifierState?.('AltGraph') ||
      (mac ? !event.metaKey || event.ctrlKey : !event.ctrlKey || event.metaKey)) return null;
  const direction = event.key === 'ArrowUp' ? -1 : event.key === 'ArrowDown' ? 1 : null;
  return direction && promptBindingFree(direction, keymap) ? direction : null;
}

function elapsed(ms: number): string {
  if (ms < 1000) return Math.max(0, Math.floor(ms)) + ' ms';
  if (ms < 60_000) return (ms / 1000).toFixed(1) + ' s';
  return Math.floor(ms / 60_000) + ' min ' + Math.floor(ms / 1000) % 60 + ' s';
}

// A line marker follows reflow and trim but survives an erase-in-line.
// Keep only a numeric display check on completed commands. Skip padding
// cells and follow soft wraps so resizing doesn't look like replacement.
function promptStamp(term: Terminal, marker: IMarker) {
  const buffer = term.buffer.active;
  const cell = buffer.getNullCell?.();
  if (!cell) return;
  let remaining = 512;
  let stamp = 0x811c9dc5;
  for (let y = marker.line; y < buffer.length && remaining > 0; y++) {
    const line = buffer.getLine(y);
    if (!line || (y !== marker.line && !line.isWrapped)) break;
    const width = Math.min(line.length, term.cols, remaining);
    if (!width) break;
    for (let x = 0; x < width; x++) {
      const value = line.getCell(x, cell);
      if (!value) continue;
      const code = value.isInvisible() ? -1 : value.getCode();
      if (!code) continue;
      // For combined glyphs getCode returns just the final code point.
      if (code > 127) stamp = Math.imul(stamp ^ value.getChars().charCodeAt(0), 0x01000193);
      stamp = Math.imul(stamp ^ code, 0x01000193);
    }
    remaining -= width;
  }
  return stamp;
}

function currentPrompt(term: Terminal, row: Anchor) {
  if (!row.ready || row.marker.isDisposed) return false;
  if (row.stamp === undefined || row.stamp === promptStamp(term, row.marker)) return true;
  row.ready = false;
  // xterm may be iterating over the decorations. Hide and reject the
  // stale result now, then release only this marker once rendering ends.
  queueMicrotask(() => row.marker.dispose());
  return false;
}

/** Let xterm own row tracking through scrolling, reflow and trimming. Draw
 * just outside its clipped screen so the first character remains readable. */
function finish(term: Terminal, host: HTMLElement, row: Anchor, code: number | undefined, ms: number) {
  row.stamp = promptStamp(term, row.marker);
  const decoration = term.registerDecoration({ marker: row.marker });
  if (!decoration) return;
  const dot = document.createElement('span');
  dot.className = 'terminal-prompt-mark';
  dot.dataset.result = code === undefined ? 'done' : code === 0 ? 'ok' : 'failed';
  dot.title = (code === undefined ? 'Shell reported completion' : 'Shell reported exit code ' + code) +
    ' after ' + elapsed(ms);
  dot.setAttribute('role', 'img');
  dot.setAttribute('aria-label', dot.title);
  decoration.onRender((cell) => {
    if (cell.style.display === 'none' || term.buffer.active.type !== 'normal' || !currentPrompt(term, row)) {
      dot.remove();
      return;
    }
    cell.style.pointerEvents = 'none';
    dot.style.top = cell.style.top;
    dot.style.height = cell.style.height;
    if (!dot.parentElement) host.appendChild(dot);
  });
  decoration.onDispose(() => dot.remove());
}

export function terminalPrompts(term: Terminal, host: HTMLElement): TerminalPrompts | undefined {
  if (!term.parser?.registerOscHandler || !term.registerMarker || !term.registerDecoration) return;
  const anchors = new Set<Anchor>();
  let pending: Anchor | undefined;
  let active = false;
  let generation = 0;

  function clear() {
    active = false;
    generation++;
    pending = undefined;
    for (const anchor of anchors) anchor.marker.dispose();
    anchors.clear();
  }

  function begin() {
    const marker = term.registerMarker(0);
    if (!marker || marker.isDisposed) return;
    // A redraw of a prompt can repeat A on the same row.
    for (const row of anchors) if (row.marker.line === marker.line) row.marker.dispose();
    if (anchors.size >= TERMINAL_PROMPT_LIMIT) anchors.values().next().value?.marker.dispose();
    const row: Anchor = { marker, ready: false };
    anchors.add(row);
    pending = row;
    marker.onDispose(() => {
      anchors.delete(row);
      if (pending === row) pending = undefined;
    });
  }

  const osc = term.parser.registerOscHandler(133, (data) => {
    if (!active || term.buffer.active.type !== 'normal') return true;
    // A/B enclose the prompt. C starts the timed command, D ends it.
    // Recognize only the small shell-integration vocabulary we use.
    if (data.length <= 80 && /^A(?:;(?:cl=m|aid=[a-z0-9._-]{1,32})){0,2}$/iu.test(data)) {
      begin();
    } else if (pending && data === 'B' && !pending.ready) {
      pending.ready = true;
    } else if (pending && data === 'C' && pending.started === undefined) {
      pending.ready = true;
      pending.started = performance.now();
    } else {
      const finished = pending;
      pending = undefined;
      const match = data.length <= 13 ? /^D(?:;(-?\d{1,10}))?$/u.exec(data) : null;
      if (!match || finished?.started === undefined || finished.marker.isDisposed) return true;
      const code = match[1] === undefined ? undefined : Number(match[1]);
      if (code !== undefined && (code < -0x8000_0000 || code > 0xffff_ffff)) return true;
      finish(term, host, finished, code, performance.now() - finished.started);
    }
    return true;
  });

  function target(direction: Direction): number | undefined {
    const buffer = term.buffer.active;
    if (!active || buffer.type !== 'normal') return;
    // Check the nearest candidate first, including offscreen replacements.
    const ordered = [...anchors].sort((a, b) => direction * (a.marker.line - b.marker.line));
    for (const row of ordered) {
      const { marker } = row;
      if (marker.line < 0 || marker.line >= buffer.length) continue;
      const line = Math.min(buffer.baseY, marker.line);
      if ((line - buffer.viewportY) * direction > 0 && currentPrompt(term, row)) return line;
    }
  }

  return {
    start() {
      clear();
      const ticket = generation;
      // xterm writes are asynchronous and reset() preserves the write queue.
      // Drain old output before accepting marks from a restarted shell.
      term.write('', () => { if (generation === ticket) active = true; });
    },
    stop: clear,
    dispose() { clear(); osc.dispose(); },
    hasPrompt() {
      const buffer = term.buffer.active;
      if (!active || buffer.type !== 'normal') return false;
      for (const row of anchors) {
        if (row.marker.line >= 0 && row.marker.line < buffer.length && currentPrompt(term, row)) return true;
      }
      return false;
    },
    canJump: (direction) => target(direction) !== undefined,
    jump(direction) {
      const destination = target(direction);
      if (destination === undefined) return false;
      term.scrollToLine(destination);
      return true;
    },
  };
}
