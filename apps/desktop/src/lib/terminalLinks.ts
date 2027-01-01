import type { IBuffer, IBufferCellPosition, ILink, ILinkProvider, IViewportRange, Terminal } from '@xterm/xterm';
import type { DirectoryReview, TerminalDirectories } from './terminalDirectories';

export interface TerminalLocation {
  path: string;
  line?: number;
  column?: number;
}

interface Match {
  start: number;
  end: number;
  location: TerminalLocation;
}

const MAX_TEXT = 16_384;
const MAX_ROWS = 64;

function coordinate(value: string | undefined): number | undefined {
  const n = Number(value);
  return Number.isInteger(n) && n > 0 && n <= 0xffff_ffff ? n : undefined;
}

/** File URIs without an authority only. Avoid URL normalization, which
 * would discard traversal components before the host can reject them. */
function localPath(raw: string, numbered: boolean): string | null {
  if (/^file:\/\/\/[^/]/iu.test(raw)) {
    if (/[?#]|%2f|%5c/iu.test(raw)) return null;
    try { raw = decodeURIComponent(raw.slice(7)); } catch { return null; }
    if (/^\/[a-z]:\//iu.test(raw)) raw = raw.slice(1);
  }
  if (!raw || raw.length > 4096 || raw !== raw.trim() || /[\p{Cc}\p{Bidi_Control}\u2028\u2029]/u.test(raw) ||
      raw.startsWith('\\') || /^[~$]/u.test(raw)) return null;
  const path = raw.replaceAll('\\', '/');
  const body = /^[a-z]:\//iu.test(path) ? path.slice(3) : path;
  if (!body || body.includes(':') || path.includes('//') || body.endsWith('/') ||
      /(?:^|\/)\.\.(?:\/|$)/u.test(body) || /[?*|<>]/u.test(body)) return null;
  const name = body.slice(body.lastIndexOf('/') + 1);
  if (!name || name === '.' || name === '..') return null;
  if (!numbered && !body.includes('/') && !/\.[\p{L}][\p{L}\d_-]{0,15}$/u.test(name)) return null;
  return path;
}

// A closing parenthesis followed by an extension or separator can
// belong to the name (file(1).ts, app/(group)/page.tsx). Pair these
// once, without looking across paths, arguments or independent words.
function filenameGroups(text: string) {
  const groups = new Map<number, number>();
  if (!text.includes('(')) return groups;
  const starts: number[] = [];
  const tail = /[\\/]|[\p{L}\p{N}_-]*\.[\p{L}\p{N}_]/uy;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i]!;
    if (ch === '(') starts.push(i);
    else if (ch === ')') {
      const start = starts.pop();
      tail.lastIndex = i + 1;
      if (start !== undefined && i > start + 1 && (text[i + 1] === '(' || tail.test(text))) groups.set(start, i + 1);
    } else if (ch === '\\' && text[i + 1] === ' ') i++;
    else if (ch === ',' && /\d,\d/u.test(text.slice(i - 1, i + 2))) continue;
    else if (/[\s"'<>[\]{},;:/\\]/u.test(ch)) starts.length = 0;
  }
  return groups;
}

// Join shell-escaped spaces and quoted sections before testing a path.
// Keep the printed offsets, including quotes and backslashes, for xterm.
function* fileWords(text: string) {
  const groups = filenameGroups(text);
  const boundary = (i: number) => /[\s<>()[\]{},;]/u.test(text[i]!) && !groups.has(i);
  let at = 0;
  while (at < text.length) {
    if (boundary(at)) { at++; continue; }
    let start = at;
    let quoted = false;
    let escaped = false;
    let word = '';
    while (at < text.length && !boundary(at)) {
      const ch = text[at]!;
      const apostrophe = ch === "'" && at > start && /[\p{L}\d]'[\p{L}\d]/u.test(text.slice(at - 1, at + 2));
      if (ch === '(') {
        const next = groups.get(at)!;
        const group = text.slice(at, next);
        escaped ||= group.includes('\\ ');
        word += group.replaceAll('\\ ', ' ');
        at = next;
      } else if (ch === '\\' && text[at + 1] === ' ') {
        word += ' ';
        escaped = true;
        at += 2;
      } else if (ch === '"' || (ch === "'" && !apostrophe)) {
        const close = text.indexOf(ch, at + 1);
        if (close < 0) return; // Never offer just the tail of an unfinished quotation.
        if (!quoted && /^[\w-]+=$/u.test(word)) { word = ''; start = at; }
        word += text.slice(at + 1, close);
        quoted = true;
        at = close + 1;
      } else {
        word += ch;
        at++;
      }
    }
    // Mixing a shell escape with Windows separators is ambiguous. Reject
    // the whole token so a suffix cannot resolve to a different file.
    if ((quoted && word.includes('\\ ')) ||
        (escaped && (word.includes('\\') || /^[a-z]: /iu.test(word)))) continue;
    let end = at;
    while (end > start && '.!:'.includes(text[end - 1]!)) end--;
    yield { start, end, quoted, path: word.slice(0, word.length - (at - end)) };
  }
}

/** UTF-16 offsets in printed text, independent of the terminal cell width. */
export function terminalLocations(text: string): Match[] {
  if (text.length > MAX_TEXT) return [];
  const matches: Match[] = [];
  let possibleTail = -1;
  let blockedFragment = -1;
  for (const token of fileWords(text)) {
    if (matches.length >= 64) break;
    const { start, quoted } = token;
    let { path, end } = token;
    const afterStem = start === possibleTail;
    possibleTail = !quoted && text[end] === ' ' && /[\\/][^\\/.\s:]+$/u.test(path) ? end + 1 : -1;
    const rest = text.slice(end, end + 48);
    const after = /^\((\d+)(?:,\s*(\d+))?\)(?=$|[\s:),;\]}>]|\.(?:\s|$))/u.exec(rest) ??
      (quoted ? /^,\s*line\s+(\d+)\b/iu.exec(rest) : null);
    // Do not offer either side of an unresolved group as a shorter file.
    if (!quoted && !after && text[end] === '(') {
      if (/[\\/]/u.test(path)) blockedFragment = end + 1;
      continue;
    }
    if (start === blockedFragment || (!quoted && text[start - 1] === ')' && path.startsWith('.'))) continue;
    const suffix = after ? null : /:(\d+)(?::(\d+))?$/u.exec(path);
    if (suffix) path = path.slice(0, -suffix[0].length);
    if (after) end += after[0].length;
    const numbers = after ?? suffix;
    // A single space between an unfinished directory-qualified stem and
    // a numbered filename (src/my test.rs:7) identifies neither half
    // reliably. Don't guess at a join or offer an unrelated root file.
    if (afterStem && numbers && !quoted && !/[\\/]/u.test(path) && path.includes('.')) {
      if (matches.at(-1)?.end === start - 1) matches.pop();
      continue;
    }
    const line = coordinate(numbers?.[1]);
    const column = coordinate(numbers?.[2]);
    if (numbers && (!line || (numbers[2] && !column))) continue;
    const local = localPath(path, !!line);
    if (local) matches.push({ start, end, location: { path: local, line, column } });
  }
  return matches;
}

type VisibleLine = {
  text: string;
  cells: IBufferCellPosition[];
  concealed: boolean[];
  start: number;
};

// Parse the complete token before checking visibility. Replacing SGR 8
// cells with spaces could turn a visible suffix into another file link.
function visibleSpan(row: VisibleLine, start: number, end: number): boolean {
  if (!row.concealed.length) return true;
  for (let i = start; i < end; i++) if (row.concealed[i]) return false;
  return true;
}

/** xterm uses one-based inclusive ranges. A wide glyph occupies two cells,
 * a combining sequence occupies one, and neither changes the source offsets. */
function visibleLine(buffer: IBuffer, y: number, columns: number): VisibleLine | null {
  let start = y - 1;
  while (buffer.getLine(start)?.isWrapped) {
    if (--start < 0 || y - start > MAX_ROWS) return null;
  }
  let text = '';
  const cells: IBufferCellPosition[] = [];
  const concealed: boolean[] = [];
  for (let row = start; row < start + MAX_ROWS; row++) {
    const line = buffer.getLine(row);
    if (!line) return null;
    const next = buffer.getLine(row + 1);
    const width = Math.min(line.length, columns);
    for (let x = 0; x < width; x++) {
      const cell = line.getCell(x);
      if (!cell || cell.getWidth() === 0) continue;
      // xterm may leave a padding cell when wrapping a double-width glyph.
      if (x === width - 1 && !cell.getChars() && next?.isWrapped && next.getCell(0)?.getWidth() === 2) continue;
      const chars = cell.getChars() || ' ';
      if (text.length + chars.length > MAX_TEXT) return null;
      text += chars;
      const pos = { x: x + 1, y: row + 1 };
      const hidden = cell.isInvisible() !== 0;
      for (let i = 0; i < chars.length; i++) {
        if (hidden) concealed[cells.length] = true;
        cells.push(pos);
      }
    }
    if (!next?.isWrapped) return { text, cells, concealed, start };
  }
  return null;
}

export function terminalLinkClick(event: MouseEvent, mac: boolean): boolean {
  return event.button === 0 && !event.altKey && !event.shiftKey &&
    !event.getModifierState?.('AltGraph') && (mac ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey);
}

export function terminalMouseTracking(term: Terminal | undefined): boolean {
  return (term?.modes?.mouseTrackingMode ?? 'none') !== 'none';
}

/** xterm's linkifier calls activate on mouseup, even if it also sent the
 * press to a program. Bind one local activation to the exact release. Never
 * cancel the application's mouse handling or retain a path, URL or event. */
export function terminalLinkGestures(
  term: Terminal, host: HTMLElement, mac: boolean,
  capture: () => (() => boolean) | null,
) {
  const doc = host.ownerDocument;
  const releases = new WeakMap<MouseEvent, () => boolean>();
  let generation = 0;
  let pending: (() => boolean) | null = null;
  function cancel() {
    pending = null;
    doc.removeEventListener('mousedown', cancel, true);
    doc.removeEventListener('mouseup', release, true);
    doc.defaultView?.removeEventListener('blur', cancel);
  }
  function revoke() {
    generation++;
    if (pending) cancel();
  }
  function release(event: MouseEvent) {
    const current = pending;
    cancel();
    if (current && event.target instanceof Node && host.contains(event.target) &&
        terminalLinkClick(event, mac) && current()) releases.set(event, current);
  }
  function press(event: MouseEvent) {
    if (!terminalLinkClick(event, mac) || terminalMouseTracking(term)) return;
    const owner = capture();
    if (!owner) return;
    const token = ++generation;
    pending = () => token === generation && !terminalMouseTracking(term) && owner();
    doc.addEventListener('mousedown', cancel, true);
    doc.addEventListener('mouseup', release, true);
    doc.defaultView?.addEventListener('blur', cancel);
  }
  // A program can enable and disable tracking in a single write before
  // release or while a link confirmation is on screen. Observe DECSET
  // without consuming any control sequence, including combined settings.
  const mode = term.parser?.registerCsiHandler?.({ prefix: '?', final: 'h' }, (params) => {
    if (params.some((n) => n === 9 || n === 1000 || n === 1002 || n === 1003)) revoke();
    return false;
  });
  host.addEventListener('mousedown', press, true);
  return {
    revoke,
    claim(event: MouseEvent) {
      const current = releases.get(event);
      releases.delete(event);
      return current?.() ? current : null;
    },
    dispose() {
      revoke();
      host.removeEventListener('mousedown', press, true);
      mode?.dispose();
    },
  };
}

/** xterm can reuse a row's ordinary providers after mouseleave, even
 * when a redraw gave the same printed text an OSC 8 target. Observe
 * actual lookups before those providers, never infer ownership from an
 * underline. Hold only the queried row and the row pressed for review. */
export function terminalLinkRows(term: Terminal) {
  type Query = { line: number };
  let hovered: Query | undefined;
  let pressed: Query | undefined;
  let encoding = false;
  function clear() {
    hovered = pressed = undefined;
  }
  function reset() {
    clear();
    encoding = false;
  }
  function retire() {
    if (!hovered && !pressed) return;
    const buffer = term.buffer.active;
    const y = buffer.baseY + buffer.cursorY + 1;
    // Include the rest of a soft-wrapped token, not a neighboring line.
    const touches = (query: Query) => {
      const top = Math.min(y, query.line);
      const bottom = Math.max(y, query.line);
      if (bottom - top >= MAX_ROWS) return false;
      for (let i = top; i < bottom; i++) if (!buffer.getLine(i)?.isWrapped) return false;
      return true;
    };
    if (hovered && touches(hovered)) hovered = undefined;
    if (pressed && touches(pressed)) pressed = undefined;
  }
  const written = () => { if (encoding) retire(); };
  const observer = term.registerLinkProvider?.({
    provideLinks(y, done) {
      hovered = { line: y };
      done(undefined);
    },
  });
  const listeners = observer ? [
    observer,
    term.parser.registerOscHandler(8, (data) => {
      retire();
      const separator = data.indexOf(';');
      encoding = separator >= 0 && separator + 1 < data.length;
      return false;
    }),
    term.onLineFeed?.(written),
    term.onWriteParsed?.(written),
    term.buffer?.onBufferChange?.(reset),
    term.onResize?.(clear),
  ] : [];
  return {
    clear,
    reset,
    hold() { pressed = hovered; },
    review(first: number, last: number) {
      const query = hovered;
      if (!listeners.length || !query || query.line < first || query.line > last) return null;
      return () => query === hovered || query === pressed;
    },
    dispose() {
      reset();
      for (const listener of listeners.splice(0)) listener?.dispose();
    },
  };
}

/** WebLinksAddon reports one-based inclusive buffer cells when hovered.
 * Match the entire token again at activation and approval. Don't retain
 * unrelated command text, which can contain private inputs. */
export function terminalWebCells(
  term: Terminal, uri: string, range: IViewportRange, ownership?: ReturnType<typeof terminalLinkRows>,
): (() => boolean) | null {
  const { cols, rows } = term;
  const start = { ...range.start };
  // xterm also represents a link ending at the right margin as column
  // zero of the next row.
  const end = range.end.x === 0 ? { x: cols, y: range.end.y - 1 } : { ...range.end };
  const buffer = term.buffer.active;
  const top = buffer.viewportY;
  const source = ownership?.review(start.y, end.y);
  if (ownership && !source) return null;
  if (!uri || uri.length > 2048 || end.y - start.y >= MAX_ROWS ||
      start.y <= top || end.y > top + rows || end.y < start.y) return null;
  const current = () => {
    if ((source && !source()) || term.hasSelection() || term.buffer.active !== buffer || buffer.viewportY !== top ||
        term.cols !== cols || term.rows !== rows) return false;
    const row = visibleLine(buffer, start.y, cols);
    if (!row) return false;
    const first = row.cells.findIndex(cell => cell.x === start.x && cell.y === start.y);
    if (first < 0 || !row.text.startsWith(uri, first)) return false;
    const next = first + uri.length;
    const last = row.cells[next - 1];
    return last?.x === end.x && last.y === end.y && visibleSpan(row, first, next) &&
      (first === 0 || /[\s"'(<\[=]/.test(row.text[first - 1])) &&
      /^(?:[.,;:!?)}\]>"']*(?:\s|$))/.test(row.text.slice(next));
  };
  return current() ? current : null;
}

/** xterm gives OSC 8 links a target separate from the visible label and
 * reports a single physical line. Never offer a partial, styled-over,
 * concealed or differently labelled destination. */
export function terminalEncodedWebCells(term: Terminal, uri: string, range: IViewportRange) {
  const { x, y } = range.start;
  if (y !== range.end.y || x < 1 || range.end.x > term.cols ||
      range.end.x - x + 1 !== uri.length || !/^[!-~]+$/.test(uri)) return null;
  const token = terminalWebCells(term, uri, range);
  if (!token) return null;
  const current = () => {
    if (!token()) return false;
    const line = term.buffer.active.getLine(y - 1);
    if (!line) return false;
    for (let offset = 0; offset < uri.length; offset++) {
      const cell = line.getCell(x - 1 + offset);
      if (!cell || cell.getWidth() !== 1 || cell.getChars() !== uri[offset] ||
          cell.isInvisible() || !cell.isFgDefault() || !cell.isBgDefault()) return false;
    }
    return true;
  };
  return current() ? current : null;
}

/** Links belong to the exact live id and the cells that were hovered.
 * Output, scrollback recycling and restart can all invalidate a pending click. */
export function terminalFileProvider(
  term: Terminal, mac: boolean, running: () => string | null,
  open: (location: TerminalLocation, id: string, directory?: DirectoryReview) => void,
  directories?: TerminalDirectories,
  gestures?: ReturnType<typeof terminalLinkGestures>,
  ownership?: ReturnType<typeof terminalLinkRows>,
): ILinkProvider {
  return {
    provideLinks(y, callback) {
      const source = ownership?.review(y, y);
      if (ownership && !source) return callback(undefined);
      const id = running();
      const buffer = term.buffer.active;
      const cols = term.cols;
      const row = id && visibleLine(buffer, y, cols);
      if (!id || !row) return callback(undefined);
      const links: ILink[] = [];
      for (const match of terminalLocations(row.text)) {
        const start = row.cells[match.start]!;
        const last = row.cells[match.end - 1]!;
        if (start.y > y || last.y < y || !visibleSpan(row, match.start, match.end)) continue;
        const relative = !/^(?:\/|[a-z]:\/)/iu.test(match.location.path);
        const directory = relative ? directories?.review(start, last) : undefined;
        if (directory === null) continue;
        const live = () => {
          if ((source && !source()) || running() !== id || term.buffer.active !== buffer || term.cols !== cols ||
              (directory && !directory.current())) return false;
          const current = visibleLine(buffer, y, cols);
          return current?.start === row.start && current.text === row.text &&
            visibleSpan(current, match.start, match.end);
        };
        const width = buffer.getLine(last.y - 1)?.getCell(last.x - 1)?.getWidth() ?? 1;
        links.push({
          range: { start, end: { x: last.x + width - 1, y: last.y } },
          text: row.text.slice(match.start, match.end),
          activate(event) {
            const gesture = gestures?.claim(event);
            if ((gestures && !gesture) || terminalMouseTracking(term) ||
                !terminalLinkClick(event, mac) || term.hasSelection() || !live()) return;
            event.preventDefault();
            if (directories || gesture) {
              const current = () => (gesture?.() ?? !terminalMouseTracking(term)) && live();
              open(match.location, id, { ...directory, current });
            } else open(match.location, id);
          },
        });
      }
      callback(links.length ? links : undefined);
    },
  };
}
