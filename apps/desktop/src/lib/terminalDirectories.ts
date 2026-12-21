import type { IBufferCellPosition, IMarker, Terminal } from '@xterm/xterm';

export const TERMINAL_DIRECTORY_LIMIT = 64;
const REPORT_LIMIT = 4096;

interface Scope { directoryHint?: string }
interface Anchor {
  marker: IMarker;
  column: number;
  columns: number;
  scope: Scope | null;
}

export interface DirectoryReview extends Scope {
  current(): boolean;
}

export interface TerminalDirectories {
  start(): void;
  stop(): void;
  clear(): void;
  dispose(): void;
  review(start: IBufferCellPosition, end: IBufferCellPosition): DirectoryReview | null;
}

// Keep the original spelling for native validation. The shell can print
// arbitrary text, so a malformed report blocks relative navigation rather
// than silently reusing the preceding directory. The host alone knows the
// machine name and verifies physical containment when the user clicks.
export function terminalDirectoryHint(raw: string): string | null {
  if (raw.length > REPORT_LIMIT || new TextEncoder().encode(raw).length > REPORT_LIMIT ||
      !/^file:\/\//iu.test(raw)) return null;
  const slash = raw.indexOf('/', 7);
  if (slash < 0) return null;
  const host = raw.slice(7, slash);
  if (host && host !== '[::1]' && host !== '::1' && (host.length > 253 ||
      !host.split('.').every((label) => /^[a-z\d-]{1,63}$/iu.test(label) &&
        !label.startsWith('-') && !label.endsWith('-')))) return null;
  const path = raw.slice(slash);
  if (path.includes('//') || /%(?:2f|5c|3a|25)/iu.test(path)) return null;
  let decoded: string;
  try { decoded = decodeURIComponent(path); } catch { return null; }
  if (/[\p{Cc}\p{Default_Ignorable_Code_Point}\p{Bidi_Control}\p{Cs}\u2028\u2029\ufffd\\?#*"|<>]/u.test(decoded) ||
      decoded.replace(/^\/[a-z]:\//iu, '/').includes(':') ||
      decoded.split('/').some((part) => part === '.' || part === '..' || part.trim() !== part)) return null;
  return raw;
}

/** Bind OSC 7 to printed cells in this PTY only. xterm's parser handles
 * byte fragments, BEL and ST. Markers follow scrollback and reflow. */
export function terminalDirectories(term: Terminal): TerminalDirectories | undefined {
  if (!term.parser?.registerOscHandler || !term.registerMarker || !term.onLineFeed) return;
  const anchors: Anchor[] = [];
  let active = false;
  let started = false;
  let generation = 0;
  let view = 0;
  let furthestRow = 0;
  let clearedBase: number | undefined;
  // No report yet means the verified launch directory. Null means unknown.
  let prefix: Scope | null = {};
  let latest: Scope | null = prefix;

  function reset(scope: Scope | null) {
    view++;
    furthestRow = 0;
    clearedBase = undefined;
    for (const anchor of anchors.splice(0)) anchor.marker.dispose();
    prefix = latest = scope;
  }

  function stop() {
    active = false;
    generation++;
    reset(null);
  }

  function mark(column: number, scope: Scope | null, offset = 0) {
    const marker = term.registerMarker(offset);
    if (!marker || marker.isDisposed) return reset(null);
    const previous = anchors.at(-1);
    if (previous && (previous.marker.line > marker.line ||
        (previous.marker.line === marker.line && previous.column > column))) {
      // A cursor rewrite cannot assign a new base to older output.
      reset(null);
      scope = null;
    } else if (previous && previous.marker.line === marker.line && previous.column === column) {
      anchors.pop();
      previous.marker.dispose();
    }
    if (anchors.length >= TERMINAL_DIRECTORY_LIMIT) {
      prefix = null;
      anchors.shift()?.marker.dispose();
    }
    const anchor: Anchor = { marker, column, columns: term.cols, scope };
    anchors.push(anchor);
    latest = scope;
    marker.onDispose(() => {
      const index = anchors.indexOf(anchor);
      if (index < 0) return;
      anchors.splice(index, 1);
      // xterm can also erase a marker in the middle of history. Never
      // extend an older directory through a vanished boundary.
      prefix = null;
      for (let i = 0; i < index; i++) anchors[i]!.scope = null;
    });
  }

  // ED 2 erases the visible screen's markers, but keeps scrollback. Retire
  // only erased boundaries and re-anchor the shell directory on the first
  // cleared row after xterm completes its default erase.
  const erase = term.parser.registerCsiHandler({ final: 'J' }, (params) => {
    const buffer = term.buffer.active;
    if (active && buffer.type === 'normal' && params[0] === 2 && !term.options.scrollOnEraseInDisplay) {
      view++;
      const first = anchors.findIndex(({ marker }) => marker.line >= buffer.baseY);
      if (first >= 0) {
        for (const anchor of anchors.splice(first)) anchor.marker.dispose();
        clearedBase = buffer.baseY;
      }
      furthestRow = buffer.baseY;
    }
    return false;
  });

  function finishErase() {
    const buffer = term.buffer.active;
    if (clearedBase === undefined || buffer.type !== 'normal') return;
    const offset = Math.min(clearedBase, buffer.baseY) - buffer.baseY - buffer.cursorY;
    clearedBase = undefined;
    mark(0, latest, offset);
  }

  function noteCursor() {
    const buffer = term.buffer.active;
    if (active && buffer.type === 'normal') {
      finishErase();
      furthestRow = Math.max(furthestRow, buffer.baseY + buffer.cursorY);
    }
  }

  // A program may return to old output without actually clearing it. A
  // directory report there cannot safely label pre-existing diagnostics.
  function existingOutput(): boolean {
    const buffer = term.buffer.active;
    const row = buffer.baseY + buffer.cursorY;
    if (buffer.getLine(row)?.translateToString(true, buffer.cursorX)) return true;
    for (let y = row + 1; y <= furthestRow && y < buffer.length; y++) {
      if (buffer.getLine(y)?.translateToString(true)) return true;
    }
    return false;
  }

  const cursor = term.onCursorMove(noteCursor);
  const osc = term.parser.registerOscHandler(7, (raw) => {
    const buffer = term.buffer.active;
    if (active && buffer.type === 'normal') {
      const directoryHint = existingOutput() ? null : terminalDirectoryHint(raw);
      noteCursor();
      mark(buffer.cursorX, directoryHint ? { directoryHint } : null);
    }
    return true;
  });
  const lines = term.onLineFeed(() => {
    // Renew a long-running command's base before the original report is
    // trimmed. Bound the number of live markers even under heavy output.
    noteCursor();
    if (!active || !latest?.directoryHint) return;
    const buffer = term.buffer.active;
    if (buffer.type !== 'normal') return;
    const last = anchors.at(-1);
    if (!last || buffer.baseY + buffer.cursorY - last.marker.line >= 128) mark(0, latest);
  });
  const buffers = term.buffer.onBufferChange(() => { view++; });

  function at(position: IBufferCellPosition): Scope | null {
    for (let i = anchors.length - 1; i >= 0; i--) {
      const row = anchors[i]!;
      if (row.marker.isDisposed || row.marker.line >= position.y) continue;
      if (row.marker.line === position.y - 1) {
        if (row.column && row.columns !== term.cols) return null;
        if (row.column >= position.x) continue;
      }
      return row.scope;
    }
    return prefix;
  }

  return {
    start() {
      stop();
      const ticket = generation;
      // reset() preserves the write queue. Drain it before activation and
      // cancel a partial control sequence left by the previous shell. CAN
      // is a renderer byte only, never sent to the PTY.
      term.write(started ? '\x18' : '', () => {
        if (ticket !== generation) return;
        reset({});
        active = true;
      });
      started = true;
    },
    stop,
    clear() {
      if (active && term.buffer.active.type === 'normal') reset(latest);
    },
    dispose() { stop(); osc.dispose(); erase.dispose(); cursor.dispose(); lines.dispose(); buffers.dispose(); },
    review(start, end) {
      const buffer = term.buffer.active;
      if (!active || buffer.type !== 'normal') return null;
      finishErase();
      const scope = at(start);
      if (!scope || scope !== at(end)) return null;
      const captured = view;
      return {
        ...scope,
        current: () => active && captured === view && term.buffer.active === buffer &&
          scope === at(start) && scope === at(end),
      };
    },
  };
}
