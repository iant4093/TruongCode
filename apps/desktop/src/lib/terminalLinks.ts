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

/** UTF-16 offsets in printed text, independent of the terminal cell width. */
export function terminalLocations(text: string): Match[] {
  if (text.length > MAX_TEXT) return [];
  const matches: Match[] = [];
  const words = /"([^"]+)"|'([^']+)'|[^\s"'<>()[\]{},;]+/gu;
  for (const token of text.matchAll(words)) {
    if (matches.length >= 64) break;
    const start = token.index;
    const quoted = token[1] ?? token[2];
    // A terminal can print a full line of punctuation. Trim in one pass
    // so a long non-matching token cannot cause regex backtracking.
    let length = token[0].length;
    while (length && '.!:'.includes(token[0][length - 1]!)) length--;
    let path = quoted ?? token[0].slice(0, length);
    let end = start + (quoted === undefined ? path.length : token[0].length);
    const rest = text.slice(end, end + 48);
    const after = /^\((\d+)(?:,\s*(\d+))?\)(?=$|[\s:),;])/u.exec(rest) ??
      (quoted ? /^,\s*line\s+(\d+)\b/iu.exec(rest) ?? /^:(\d+)(?::(\d+))?\b/u.exec(rest) : null);
    const suffix = after ? null : /:(\d+)(?::(\d+))?$/u.exec(path);
    if (suffix) path = path.slice(0, -suffix[0].length);
    if (after) end += after[0].length;
    const numbers = after ?? suffix;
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
  start: number;
};

/** xterm uses one-based inclusive ranges. A wide glyph occupies two cells,
 * a combining sequence occupies one, and neither changes the source offsets. */
function visibleLine(buffer: IBuffer, y: number, columns: number): VisibleLine | null {
  let start = y - 1;
  while (buffer.getLine(start)?.isWrapped) {
    if (--start < 0 || y - start > MAX_ROWS) return null;
  }
  let text = '';
  const cells: IBufferCellPosition[] = [];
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
      for (let i = 0; i < chars.length; i++) cells.push(pos);
    }
    if (!next?.isWrapped) return { text, cells, start };
  }
  return null;
}

export function terminalLinkClick(event: MouseEvent, mac: boolean): boolean {
  return event.button === 0 && !event.altKey && !event.shiftKey &&
    !event.getModifierState?.('AltGraph') && (mac ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey);
}

/** WebLinksAddon reports one-based inclusive buffer cells when hovered.
 * Match the entire token again at activation and approval. Don't retain
 * unrelated command text, which can contain private inputs. */
export function terminalWebCells(term: Terminal, uri: string, range: IViewportRange): (() => boolean) | null {
  const { cols, rows } = term;
  const start = { ...range.start };
  // xterm also represents a link ending at the right margin as column
  // zero of the next row.
  const end = range.end.x === 0 ? { x: cols, y: range.end.y - 1 } : { ...range.end };
  const buffer = term.buffer.active;
  const top = buffer.viewportY;
  if (!uri || uri.length > 2048 || end.y - start.y >= MAX_ROWS ||
      start.y <= top || end.y > top + rows || end.y < start.y) return null;
  const current = () => {
    if (term.hasSelection() || term.buffer.active !== buffer || buffer.viewportY !== top ||
        term.cols !== cols || term.rows !== rows) return false;
    const row = visibleLine(buffer, start.y, cols);
    if (!row) return false;
    const first = row.cells.findIndex(cell => cell.x === start.x && cell.y === start.y);
    if (first < 0 || !row.text.startsWith(uri, first)) return false;
    const next = first + uri.length;
    const last = row.cells[next - 1];
    return last?.x === end.x && last.y === end.y &&
      (first === 0 || /[\s"'(<\[=]/.test(row.text[first - 1])) &&
      /^(?:[.,;:!?)}\]>"']*(?:\s|$))/.test(row.text.slice(next));
  };
  return current() ? current : null;
}

/** Links belong to the exact live id and the cells that were hovered.
 * Output, scrollback recycling and restart can all invalidate a pending click. */
export function terminalFileProvider(
  term: Terminal, mac: boolean, running: () => string | null,
  open: (location: TerminalLocation, id: string, directory?: DirectoryReview) => void,
  directories?: TerminalDirectories,
): ILinkProvider {
  return {
    provideLinks(y, callback) {
      const id = running();
      const buffer = term.buffer.active;
      const cols = term.cols;
      const row = id && visibleLine(buffer, y, cols);
      if (!id || !row) return callback(undefined);
      const links: ILink[] = [];
      for (const match of terminalLocations(row.text)) {
        const start = row.cells[match.start]!;
        const last = row.cells[match.end - 1]!;
        if (start.y > y || last.y < y) continue;
        const relative = !/^(?:\/|[a-z]:\/)/iu.test(match.location.path);
        const directory = relative ? directories?.review(start, last) : undefined;
        if (directory === null) continue;
        const live = () => {
          if (running() !== id || term.buffer.active !== buffer || term.cols !== cols ||
              (directory && !directory.current())) return false;
          const current = visibleLine(buffer, y, cols);
          return current?.start === row.start && current.text === row.text;
        };
        const width = buffer.getLine(last.y - 1)?.getCell(last.x - 1)?.getWidth() ?? 1;
        links.push({
          range: { start, end: { x: last.x + width - 1, y: last.y } },
          text: row.text.slice(match.start, match.end),
          activate(event) {
            if (!terminalLinkClick(event, mac) || term.hasSelection() || !live()) return;
            event.preventDefault();
            if (directories) open(match.location, id, { ...directory, current: live });
            else open(match.location, id);
          },
        });
      }
      callback(links.length ? links : undefined);
    },
  };
}
