import { memo, PureComponent, useEffect, useLayoutEffect, useMemo, useRef, useState, type MouseEvent, type ReactNode, type RefObject } from 'react';
import type { WorkspaceFileContent } from '../contract';
import { splitFileLines } from '../lib/files';
import type { FileFindPosition, FileHit } from '../lib/fileSearch';
import type { LinkedLines, SourceFind } from '../lib/fileFindMemory';
import type { FindOverlayRect } from '../lib/findDom';
import { clusterAt, graphemes } from '../lib/grapheme';
import { SOURCE_RUN_SIZE, sourceRuns } from '../lib/sourceRanges';
import { reviewLanguageForPath, tokenizeLines } from '../lib/reviewHighlight';
import { HighlightedLine, useCodeHighlight } from './CodeTokens';
import { beginSyntaxPointer, useSyntaxPaint } from '../lib/syntaxPointer';
import { fileQuoteDetail, MAX_FILE_CONTEXT_CHARS, type QuoteDraft } from '../lib/messageQuotes';
import { currentSourceComment, type SourceComment, type SourceCommentActions } from '../lib/sourceComments';
import { SourceComments, useSourceFingerprint } from './SourceComments';
import type { OutlineJump } from './FileOutline';
import { getContextMenuRequest } from './ContextMenu';
import { windowVisible } from '../lib/visibility';

export interface FileContextActions {
  onAdd: (draft: QuoteDraft, note?: SourceComment) => void;
  comments?: SourceCommentActions;
  shortcut: string;
  ariaShortcut?: string;
  matches: (event: KeyboardEvent) => boolean;
  commands?: {
    shortcut: string;
    matches: (event: KeyboardEvent) => boolean;
    current: () => boolean;
  };
}

export interface FileSelectionCommand {
  file: WorkspaceFileContent;
  origin: HTMLElement;
  description: string;
  current: () => boolean;
  restoreSelection?: () => void;
  add: () => void;
}

type SourceRange = { anchor: number; focus: number; gutterFile?: WorkspaceFileContent };

/** Preserve indentation and the original separators between lines. The
 * separator after the final selected line belongs to the next row. */
function sourceLines(content: string, first: number, last: number): string {
  let start = 0;
  for (let line = 1; line < first; line++) start = content.indexOf('\n', start) + 1;
  let end = start;
  for (let line = first; line < last; line++) end = content.indexOf('\n', end) + 1;
  end = content.indexOf('\n', end);
  if (end < 0) return content.slice(start);
  return content.slice(start, content[end - 1] === '\r' ? end - 1 : end);
}

interface SourceRowsProps {
  root: RefObject<HTMLDivElement | null>;
  file: WorkspaceFileContent;
  lines: readonly string[];
  tokens: ReturnType<typeof tokenizeLines>;
  blocked: boolean;
  jump?: OutlineJump;
  line?: number;
  wrapLines: boolean;
  followingHit: boolean;
  children: ReactNode;
}
type Endpoint = { code: Element; text: string; offset: number };
type SourceSelection = { focus: Element | null; anchor: Endpoint; extent: Endpoint };
type WrapAnchor = { row: Element; offset: number; left: number };
type SourcePaint = { layout: WrapAnchor | null; selection: SourceSelection | null };

export function keepSourceSelection(event: MouseEvent<HTMLButtonElement>) {
  if (event.button !== 0) return;
  const selection = document.getSelection();
  if (!selection || selection.isCollapsed) return;
  const root = event.currentTarget.closest('.file-viewer-panel, .source-snapshot')?.querySelector('.file-viewer-code');
  if (root?.contains(selection.anchorNode) && root.contains(selection.focusNode)) event.preventDefault();
}

// Read one visible logical line just before the wrap class changes. Prefer a
// selected or requested line only while it is still in view. Find has its own
// exact hit anchor, including horizontal positioning within a very long line.
function wrapAnchor({ root: { current: root }, lines, line }: SourceRowsProps): WrapAnchor | null {
  const scroll = root?.parentElement;
  if (!root || !scroll?.isConnected || !lines.length || root.closest('[hidden], [aria-hidden="true"]')) return null;
  const view = scroll.getBoundingClientRect();
  if (!view.height) return null;
  let row = line ? root.children[line - 1] : undefined;
  const top = row?.getBoundingClientRect().top;
  if (top === undefined || top < view.top || top >= view.bottom) {
    row = root.children[firstVisible(0, lines.length - 1, i =>
      root.children[i].getBoundingClientRect().bottom <= view.top + 1)];
  }
  return row ? { row, offset: row.getBoundingClientRect().top - view.top, left: scroll.scrollLeft } : null;
}

function endpoint(root: Element, lines: readonly string[], node: Node | null, offset: number): Endpoint | null {
  if (!node) return null;
  const code = (node instanceof Element ? node : node.parentElement)?.closest('.file-viewer-text');
  if (!code || !root.contains(code)) return null;
  const text = lines[Number(code.parentElement?.dataset.line) - 1];
  if (text === undefined || code.textContent !== text) return null;
  const prefix = document.createRange();
  prefix.selectNodeContents(code);
  prefix.setEnd(node, offset);
  return { code, text, offset: prefix.toString().length };
}

function resolveEndpoint(root: Element, { code, text, offset }: Endpoint): [Node, number] | null {
  if (!root.contains(code) || code.textContent !== text) return null;
  const walker = document.createTreeWalker(code, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const length = node.nodeValue?.length ?? 0;
    if (offset <= length) return [node, offset];
    offset -= length;
  }
  return offset === 0 ? [code, 0] : null;
}

/** Capture just before React replaces plain text with syntax spans. Keep
 * anchor and focus separately so backwards selections stay backwards. The
 * snapshot lasts only for this commit, never across a refresh or focus move. */
class SourceRows extends PureComponent<SourceRowsProps, object, SourcePaint | null> {
  private unwrappedLeft = 0;

  private activeRoot() {
    const root = this.props.root.current;
    return root?.isConnected && !document.hidden && document.hasFocus() &&
      !root.closest('[inert], [hidden], [aria-hidden="true"]') && !getContextMenuRequest() &&
      (document.activeElement === document.body || root.contains(document.activeElement)) ? root : null;
  }

  getSnapshotBeforeUpdate(previous: SourceRowsProps): SourcePaint | null {
    const { blocked, file, tokens, jump, wrapLines, followingHit } = this.props;
    if (blocked || previous.blocked || previous.file !== file || previous.jump !== jump) return null;
    const layout = previous.wrapLines !== wrapLines && !followingHit ? wrapAnchor(this.props) : null;
    const selection = previous.tokens !== tokens ? this.captureSelection() : null;
    return layout || selection ? { layout, selection } : null;
  }

  private captureSelection() {
    const { lines } = this.props;
    const root = this.activeRoot();
    const selection = document.getSelection();
    if (!root || !selection || selection.rangeCount !== 1 || selection.isCollapsed) return null;
    const anchor = endpoint(root, lines, selection.anchorNode, selection.anchorOffset);
    const extent = endpoint(root, lines, selection.focusNode, selection.focusOffset);
    return anchor && extent ? { focus: document.activeElement, anchor, extent } : null;
  }

  componentDidUpdate(previous: SourceRowsProps, _state: object, paint: SourcePaint | null) {
    if (previous.file !== this.props.file) this.unwrappedLeft = 0;
    const layout = paint?.layout;
    const scroll = this.props.root.current?.parentElement;
    if (layout && scroll && layout.row.parentElement === this.props.root.current) {
      const view = scroll.getBoundingClientRect();
      const scale = scroll.currentCSSZoom || (scroll.offsetWidth && view.width / scroll.offsetWidth) || 1;
      const row = layout.row.getBoundingClientRect();
      const offset = Math.max(layout.offset, -row.height / 2);
      scroll.scrollTop += (row.top - view.top - offset) / scale;
      // WebKit rounds scrollTop at fractional zoom. Keep the preceding
      // row from becoming the anchor on the next toggle.
      const drift = offset <= 1 ? layout.row.getBoundingClientRect().top - view.top : 0;
      if (drift > 1) scroll.scrollTop += Math.ceil(drift / scale);
      if (this.props.wrapLines) this.unwrappedLeft = layout.left;
      else scroll.scrollLeft = this.unwrappedLeft;
    }
    const saved = paint?.selection;
    if (!saved || document.activeElement !== saved.focus) return;
    const root = this.activeRoot();
    const selection = document.getSelection();
    if (!root || !selection || selection.rangeCount !== 1 ||
        !root.contains(selection.anchorNode) || !root.contains(selection.focusNode)) return;
    const anchor = resolveEndpoint(root, saved.anchor);
    const extent = resolveEndpoint(root, saved.extent);
    if (!anchor || !extent || (selection.anchorNode === anchor[0] && selection.anchorOffset === anchor[1] &&
        selection.focusNode === extent[0] && selection.focusOffset === extent[1])) return;
    selection.setBaseAndExtent(...anchor, ...extent);
  }

  render() {
    return this.props.children;
  }
}

// The ordinary direct read limit. A reference may name a much larger range,
// but must never expand the amount of data loaded or allocate by line number.
const MAX_REFERENCE_LINES = 2_000;

/** Diagnostic columns are one-based UTF-16 offsets. Expand an offset in a
 * surrogate pair or combining sequence to the full visible grapheme. The
 * find overlay can paint it without splitting syntax tokens or selecting text. */
function columnPosition(text: string, line: number, column: number): FileFindPosition | undefined {
  if (column < 1 || column > text.length || !Number.isSafeInteger(column)) return;
  const offset = column - 1;
  const segment = clusterAt(graphemes?.segment(text), text, offset);
  if (!segment && /[^\x00-\x7f]/u.test(text)) return;
  const start = segment?.index ?? offset;
  const hit = { line, start, end: start + (segment?.segment.length ?? 1) };
  return { current: 0, hits: {
    count: 1, at: (i) => i === 0 ? hit : undefined,
    firstOnOrAfter: (row) => row <= line ? 0 : 1,
  } };
}

// Only long plain lines take this path. Inline spans preserve text, tabs
// and native selection across each boundary, including in wrapped mode.
const LongSourceLine = memo(function LongSourceLine({ line }: { line: string }) {
  return sourceRuns(line).map((run, i) => <span key={i}>{run}</span>);
});

/** Resolve a source offset through Shiki's text nodes. A match may begin in a
 * keyword and end in another token. Never split nodes or touch the selection. */
function hitRange(root: HTMLElement, hit: FileHit): Range | null {
  const code = root.children.item(hit.line - 1)?.querySelector('.file-viewer-text');
  if (!code) return null;
  const range = document.createRange();
  if (typeof range.getBoundingClientRect !== 'function') return null;
  const walker = document.createTreeWalker(code, NodeFilter.SHOW_TEXT);
  let offset = 0;
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const end = offset + (node.nodeValue?.length ?? 0);
    if (hit.start >= offset && hit.start < end) range.setStart(node, hit.start - offset);
    if (hit.end <= end) {
      range.setEnd(node, hit.end - offset);
      return range;
    }
    offset = end;
  }
  return null;
}

/** Binary search source order. A single logical line may occupy many rows. */
function firstVisible(lo: number, hi: number, before: (index: number) => boolean): number {
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (before(mid)) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

/** Only the active occurrence moves the file scroller. Keep other highlights
 * passive and bound the work for extremely dense/minified sources. */
function FileHighlights({ find, tokens, suspended, wrapLines }: {
  find: FileFindPosition;
  tokens: ReturnType<typeof tokenizeLines>;
  suspended?: boolean;
  wrapLines: boolean;
}) {
  const layer = useRef<HTMLDivElement>(null);
  const last = useRef<{ find: FileFindPosition; wrapLines: boolean } | null>(null);
  const [rects, setRects] = useState<FindOverlayRect[]>([]);
  useLayoutEffect(() => {
    const root = layer.current?.parentElement;
    const scroll = root?.parentElement;
    if (!root || !scroll || suspended) return;
    const { hits, current } = find;
    const range = (index: number) => hitRange(root, hits.at(index)!);
    const bounds = (index: number) => range(index)?.getBoundingClientRect();
    const limit = 768;
    const redraw = () => {
      const viewport = scroll.getBoundingClientRect();
      const scale = scroll.currentCSSZoom || (scroll.offsetWidth && viewport.width / scroll.offsetWidth) || 1;
      const active = bounds(current);
      if (active && !find.passive && (find !== last.current?.find || wrapLines !== last.current.wrapLines)) {
        last.current = { find, wrapLines };
        if (active.top < viewport.top + 6 || active.bottom > viewport.bottom - 6) {
          scroll.scrollTop += (active.top - viewport.top - Math.max(8, (viewport.height - active.height) / 2)) / scale;
        }
        if (active.left < viewport.left + 6 || active.right > viewport.right - 6) {
          scroll.scrollLeft += (active.left - viewport.left - Math.max(12, (viewport.width - active.width) / 2)) / scale;
        }
      }
      const origin = root.getBoundingClientRect();
      const next: FindOverlayRect[] = [];
      const add = (index: number) => {
        const match = range(index);
        if (!match) return;
        // DOM ranges split at both soft wraps and syntax spans. Merge
        // overlapping fragments on the same row to avoid double tinting.
        const pieces = wrapLines && typeof match.getClientRects === 'function'
          ? Array.from(match.getClientRects()) : [match.getBoundingClientRect()];
        for (const rect of pieces) {
          if (rect.width <= 0 || rect.height <= 0 || next.length >= limit) continue;
          if (pieces.length > limit && (rect.bottom < viewport.top || rect.top > viewport.bottom)) continue;
          const left = (rect.left - origin.left) / scale;
          const top = (rect.top - origin.top) / scale;
          const width = rect.width / scale;
          const height = rect.height / scale;
          const prev = next.at(-1);
          if (prev?.index === index && Math.abs(prev.top - top) < 1 &&
              left <= prev.left + prev.width + 1 && left + width >= prev.left - 1) {
            const right = Math.max(prev.left + prev.width, left + width);
            prev.left = Math.min(prev.left, left);
            prev.width = right - prev.left;
          } else {
            next.push({ index, left, top, width, height });
          }
        }
      };
      add(current);
      const dense = hits.count > limit;
      const first = dense ? firstVisible(0, hits.count,
        (i) => (bounds(i)?.bottom ?? Infinity) < viewport.top) : 0;
      const end = dense ? firstVisible(first, hits.count,
        (i) => (bounds(i)?.top ?? -Infinity) <= viewport.bottom) : hits.count;
      let budget = limit;
      for (let i = first; i < end && budget > 0;) {
        const rowEnd = Math.min(end, hits.firstOnOrAfter(hits.at(i)!.line + 1));
        if (!wrapLines && dense && scroll.scrollLeft > 0) {
          i = firstVisible(i, rowEnd, (j) => (bounds(j)?.right ?? Infinity) < viewport.left);
        }
        for (; i < rowEnd && budget > 0; i++, budget--) {
          if (i === current) continue;
          if (dense && !wrapLines && (bounds(i)?.left ?? 0) > viewport.right) break;
          add(i);
        }
        i = rowEnd;
      }
      setRects(next);
    };
    redraw();
    let frame = 0;
    const schedule = () => {
      if (!frame) frame = requestAnimationFrame(() => { frame = 0; redraw(); });
    };
    if (hits.count > limit || wrapLines) scroll.addEventListener('scroll', schedule);
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(schedule);
    observer?.observe(scroll);
    observer?.observe(root);
    return () => {
      scroll.removeEventListener('scroll', schedule);
      observer?.disconnect();
      cancelAnimationFrame(frame);
    };
  }, [find, tokens, suspended, wrapLines]);
  return (
    <div ref={layer} className="file-find-highlights" aria-hidden="true">
      {rects.map(({ index, left, top, width, height }, fragment) => (
        <span key={fragment} className={'find-match' + (find.current === index ? ' is-current' : '')}
          data-file-match={index} style={{ left, top, width, height }} />
      ))}
    </div>
  );
}

// Resolve line numbers from the ordered DOM range, never the clipboard text
// (which can contain gutters and omit indentation or intervening blank lines).
export function selectedSourceRange(root: HTMLElement): SourceRange | null {
  const selection = root.ownerDocument.getSelection();
  if (!selection || selection.isCollapsed || selection.rangeCount !== 1) return null;
  const range = selection.getRangeAt(0);
  function row(node: Node): number {
    const element = node instanceof Element ? node : node.parentElement;
    const code = element?.closest<HTMLElement>('.file-viewer-text');
    const line = code?.parentElement;
    if (!line || line.parentElement !== root || !line.classList.contains('file-viewer-line')) return 0;
    const number = Number(line.dataset.line);
    return Number.isSafeInteger(number) && number > 0 && number <= root.children.length &&
      root.children.item(number - 1) === line ? number : 0;
  }
  const anchor = row(range.startContainer);
  const end = row(range.endContainer);
  if (!anchor || !end) return null;
  let focus = end;
  if (end > anchor && range.endOffset === 0) {
    // Zero in a later syntax token is inside this line. Only exclude an
    // endpoint at the very beginning of the line, before its first token.
    const last = root.querySelector('[data-line="' + end + '"] .file-viewer-text');
    if (!last) return null;
    const prefix = range.cloneRange();
    prefix.selectNodeContents(last);
    prefix.setEnd(range.endContainer, 0);
    if (!prefix.toString()) focus -= 1;
  }
  return { anchor, focus };
}

export function FileSource({
  file, context, initialLine, initialColumn, initialEndLine, suspended, find, wrapLines = false, commentsReady,
  onSelectionCommands, symbolJump, onCommentOpen, passiveJump, tabReference, currentSource,
}: {
  file: WorkspaceFileContent;
  context?: FileContextActions;
  symbolJump?: OutlineJump;
  onCommentOpen?: (open: boolean) => void;
  /** In the dock, scroll to the source but let the caller transfer focus. */
  passiveJump?: boolean;
  tabReference?: SourceFind['reference'];
  currentSource?: () => boolean;
  onSelectionCommands?: (command: FileSelectionCommand | null) => void;
  commentsReady?: () => boolean;
  initialLine?: number;
  initialColumn?: number;
  initialEndLine?: number;
  suspended?: boolean;
  find?: FileFindPosition | null;
  wrapLines?: boolean;
}) {
  const root = useRef<HTMLDivElement>(null);
  const lines = useMemo(() => splitFileLines(file.content), [file.content]);
  // Keep large and minified sources cheap to open. No HTML is accepted
  // from the tokenizer and selection and quoting always use the raw lines.
  const language = useMemo(() =>
    file.content.length <= 96 * 1024 && lines.length <= 2000 &&
    lines.every((line) => line.length <= 2000)
      ? reviewLanguageForPath(file.path) : null,
  [file.content.length, file.path, lines]);
  const { highlightReady, appearanceTick } = useCodeHighlight(language);
  const highlightable = !!language && !suspended;
  const source = useMemo(() => highlightable ? Symbol() : null, [highlightable, file]);
  const paint = useSyntaxPaint(root, source, highlightReady, appearanceTick, 'press');
  const tokens = useMemo(
    () => paint.ready && language ? tokenizeLines(lines, language) : null,
    [lines, language, paint],
  );
  const [selection, setSelection] = useState<SourceRange | null>(null);
  const composing = useRef(false);
  const [editingComment, setEditingComment] = useState(false);
  // Permission dialogs and other temporary locks withdraw the actions.
  // Keep the editor and its label mounted, never the previous callbacks.
  const [draftOwner, setDraftOwner] = useState(false);
  const draft = context?.comments?.draft;
  useLayoutEffect(() => {
    if (editingComment && draft !== undefined) setDraftOwner(draft);
  }, [editingComment, draft]);
  useLayoutEffect(() => {
    if (!editingComment) return;
    onCommentOpen?.(true);
    return () => onCommentOpen?.(false);
  }, [editingComment, onCommentOpen]);
  const [fromOutline, setFromOutline] = useState(false);
  const [requestedLine, setRequestedLine] = useState(suspended ? undefined : initialLine);
  const complete = file.truncated && !file.content.endsWith('\n') ? lines.length - 1 : lines.length;
  // The explicit jump is consumed on mount. A tab return may only repaint
  // the old marker. It must not move focus, change the gutter cursor, scroll,
  // or create a selection that could be quoted or annotated.
  const tab = useMemo(() => Symbol(), [tabReference]);
  const [returned, setReturned] = useState<{ owner: symbol; lines: LinkedLines }>();
  const linked = returned?.owner === tab && !suspended && !fromOutline && !selection
    ? returned.lines : undefined;
  const target = requestedLine ?? linked?.line;
  const targetEnd = initialEndLine ?? linked?.endLine;
  useLayoutEffect(() => {
    if (!tabReference || suspended || !currentSource?.()) return;
    if (initialLine !== undefined) {
      if (initialLine <= complete) tabReference.remember(initialLine, initialEndLine);
      return;
    }
    let disposed = false;
    void tabReference.restore().then(saved => {
      if (disposed || !saved || !currentSource() || !root.current?.isConnected ||
          root.current.closest('[inert],[hidden],[aria-hidden="true"]') || selectedSourceRange(root.current)) return;
      setReturned({ owner: tab, lines: saved });
    });
    return () => { disposed = true; };
  }, []);
  useLayoutEffect(() => {
    if (tabReference && (selection || fromOutline)) {
      tabReference.forget();
      setReturned(undefined);
      if (!fromOutline) setRequestedLine(undefined);
    }
  }, [selection, fromOutline, tabReference]);
  // The unterminated tail of a capped read is visible, but it cannot
  // establish a source location or become a keyboard jump target.
  const jump = target && target <= complete ? target : undefined;
  const [cursor, setCursor] = useState(jump ?? 1);
  const referenceEnd = !fromOutline && !selection && jump && jump <= complete && targetEnd &&
    Number.isSafeInteger(targetEnd) && targetEnd > jump && targetEnd <= 0xffff_ffff
    ? Math.min(targetEnd, complete, jump + MAX_REFERENCE_LINES - 1) : undefined;
  const [column, setColumn] = useState(initialColumn);
  const destination = useMemo(() => jump && column && !selection && !find && jump <= complete
    ? columnPosition(lines[jump - 1] ?? '', jump, column) : undefined,
  [jump, column, selection, find, complete, lines]);
  useEffect(() => {
    if (selection || find) setColumn(undefined);
  }, [selection, find]);
  const highlight = find ?? destination;
  const reference = jump && column && !selection && !find && jump <= complete
    ? 'Line ' + jump + ', column ' + column + (destination ? ' highlighted' : ' unavailable')
    : referenceEnd === undefined ? undefined :
    (jump === referenceEnd ? 'Line ' + jump : 'Lines ' + jump + '–' + referenceEnd) + ' highlighted' +
    (referenceEnd === targetEnd ? '' : ' (requested through ' + targetEnd + ')');
  const previousFile = useRef(file);
  // Jump once on opening. A subsequent disk refresh or a selection must
  // never move keyboard focus back to this line or silently quote it.
  useLayoutEffect(() => {
    if (!jump) return;
    const row = root.current?.querySelector<HTMLElement>('[data-line="' + jump + '"]');
    if (!row) return;
    row.scrollIntoView?.({ block: 'center', inline: 'nearest' });
    if (!passiveJump && (!context?.comments?.reveal || !document.activeElement?.closest('[data-source-reveal]'))) {
      (row.querySelector('button') ?? row).focus({ preventScroll: true });
    }
  }, []);
  // A symbol is a visual destination in this snapshot, never a quote,
  // comment selection, path to follow or reason to re-read the file.
  useLayoutEffect(() => {
    if (!symbolJump || symbolJump.file !== file || suspended || editingComment || !symbolJump.current()) return;
    const row = root.current?.children.item(symbolJump.line - 1);
    if (!(row instanceof HTMLElement) || row.dataset.line !== String(symbolJump.line)) return;
    if (symbolJump.clearSelection) {
      // Only a confirmed definition move consumes the lookup selection.
      // Never leave Add to chat armed on the previous symbol.
      if (root.current && selectedSourceRange(root.current)) document.getSelection()?.removeAllRanges();
      setSelection(null);
    }
    setFromOutline(true);
    setRequestedLine(symbolJump.line);
    setCursor(symbolJump.line);
    setColumn(symbolJump.column <= (lines[symbolJump.line - 1]?.length ?? 0) ? symbolJump.column : undefined);
    row.scrollIntoView?.({ block: 'center', inline: 'nearest' });
    const button = row.querySelector('button');
    if (!button) row.tabIndex = -1;
    (button ?? row).focus({ preventScroll: true });
  }, [symbolJump]);
  const start = selection ? Math.min(selection.anchor, selection.focus) : 0;
  const end = selection ? Math.max(selection.anchor, selection.focus) : 0;
  const label = start === end ? String(start) : start + '–' + end;
  const text = selection ? lines.slice(start - 1, end).join('\n') : '';
  const incomplete = file.truncated && end === lines.length && !file.content.endsWith('\n');
  const problem = !selection ? null
    : incomplete ? 'The last line is incomplete. Select earlier lines.'
    : !text.trim() ? 'Select lines containing text to add to chat.'
    : Array.from(text).length > MAX_FILE_CONTEXT_CHARS ? 'Select up to 12,000 characters to add to chat.'
    : null;
  const interactive = context !== undefined;
  const canAdd = Boolean(interactive && selection && !problem && !suspended);
  const activeSelection = useRef<SourceRange | null>(null);
  useLayoutEffect(() => {
    activeSelection.current = canAdd && !editingComment ? selection : null;
    // The range belongs to this component. Invalidate a pending command
    // immediately even when a selection update does not re-render the viewer.
    onSelectionCommands?.(null);
    return () => { activeSelection.current = null; };
  }, [canAdd, selection, editingComment]);
  const notes = context?.comments?.items;
  const fingerprint = useSourceFingerprint(file, notes !== undefined, context?.comments?.reveal?.fingerprint);
  const markers = useMemo(() => {
    // Keep a stable identity on unannotated files so completing the digest
    // never rebuilds hundreds of thousands of otherwise unchanged rows.
    if (!notes?.length || !fingerprint) return null;
    const result = new Map<number, number>();
    for (const note of notes) {
      if (currentSourceComment(note, fingerprint, file, lines)) {
        result.set(note.first, (result.get(note.first) ?? 0) + 1);
      }
    }
    return result;
  }, [notes, fingerprint, file, lines]);

  // A refreshed file may have different line numbering. Never silently quote
  // a new range under a selection made against an older snapshot.
  useLayoutEffect(() => {
    const previous = previousFile.current;
    previousFile.current = file;
    if (fromOutline && previous !== file) {
      setRequestedLine(undefined);
      setColumn(undefined);
      setFromOutline(false);
    }
    if (previous.path === file.path && previous.content === file.content &&
        previous.truncated === file.truncated && previous.size === file.size) return;
    setRequestedLine(undefined);
    setSelection(null);
    setCursor(1);
  }, [file]);

  useEffect(() => {
    if ((!interactive && !tabReference) || suspended) return;
    const change = () => {
      if (!root.current) return;
      const next = selectedSourceRange(root.current);
      if (next) {
        // The viewer may have no composer (for example in shell mode).
        // A real text selection still replaces the link in that case.
        if (!interactive) {
          tabReference?.forget();
          setReturned(undefined);
          if (!fromOutline) setRequestedLine(undefined);
          return;
        }
        setSelection((old) =>
          old?.anchor === next.anchor && old.focus === next.focus && !old.gutterFile ? old : next,
        );
        setCursor(next.focus);
      }
    };
    document.addEventListener('selectionchange', change);
    return () => document.removeEventListener('selectionchange', change);
  }, [interactive, suspended, tabReference, fromOutline]);

  // App also renders while the agent streams. Reuse the source rows until
  // a line or selection changes, even if the toolbar callbacks are replaced.
  const rows = useMemo(() => {
    function select(line: number, extend: boolean) {
      setSelection({ anchor: extend ? selection?.anchor ?? cursor : line, focus: line, gutterFile: file });
      setCursor(line);
    }
    return lines.map((line, index) => {
      const number = index + 1;
      const selected = start <= number && number <= end;
      const count = markers?.get(number);
      return (
        <div className="file-viewer-line" key={number} data-line={number} data-selected={selected || undefined}
          data-jump-range={referenceEnd !== undefined && jump !== undefined && number >= jump && number <= referenceEnd || undefined}
          data-jump={jump === number && (fromOutline || !selection) || undefined} tabIndex={jump === number && !interactive ? -1 : undefined}>
          {interactive ? (
            <button
              type="button"
              className="file-viewer-ln"
              title={(count ? count + (count === 1 ? ' comment · ' : ' comments · ') : '') +
                'Select line · Shift-click to extend'}
              data-source-comments={count}
              aria-label={'Select line ' + number}
              aria-description={count ? count + (count === 1 ? ' comment' : ' comments') +
                (number === jump && reference ? '. ' + reference : '') : number === jump ? reference : undefined}
              aria-pressed={selected}
              tabIndex={cursor === number ? 0 : -1}
              onClick={(event) => select(number, event.shiftKey)}
              onKeyDown={(event) => {
                if (event.key !== 'ArrowUp' && event.key !== 'ArrowDown') return;
                event.preventDefault();
                const next = number + (event.key === 'ArrowUp' ? -1 : 1);
                if (next < 1 || next > lines.length) return;
                if (event.shiftKey) select(next, true);
                else setCursor(next);
                root.current?.querySelector<HTMLButtonElement>('[data-line="' + next + '"] button')?.focus();
              }}
            >{number}</button>
          ) : (
            <span className="file-viewer-ln" aria-hidden="true">{number}</span>
          )}
          <code className="file-viewer-text">
            {tokens?.[index]?.length ? <HighlightedLine segments={tokens[index]} /> :
              line.length > SOURCE_RUN_SIZE ? <LongSourceLine line={line} /> : line}
          </code>
        </div>
      );
    });
  }, [file, lines, tokens, interactive, cursor, selection, start, end, jump, fromOutline, referenceEnd, reference, markers]);

  // A gutter selection is logical, so the browser has no text to copy.
  // Listen for Copy itself (including Edit → Copy), never intercept keys.
  useLayoutEffect(() => {
    if (!interactive || suspended || editingComment || selection?.gutterFile !== file ||
        start < 1 || end > complete || cursor < start || cursor > end) return;
    const copy = (event: ClipboardEvent) => {
      const code = root.current;
      const button = document.activeElement;
      if (!event.isTrusted || event.defaultPrevented || !event.cancelable || !event.clipboardData ||
          composing.current || !windowVisible() || !currentSource?.() || getContextMenuRequest() ||
          commentsReady?.() === false || context?.comments?.project?.current() === false ||
          !code?.isConnected || !(button instanceof HTMLButtonElement) || !code.contains(button) ||
          !button.matches('.file-viewer-ln[aria-pressed="true"]') || button.parentElement?.dataset.line !== String(cursor) ||
          button.closest('[hidden], [inert], [aria-hidden="true"]') || document.getSelection()?.isCollapsed === false ||
          (event.target !== button && event.target !== document.body && event.target !== document) ||
          Array.from(document.querySelectorAll('[aria-modal="true"], dialog[open]')).some(dialog => !dialog.contains(button))) return;
      const frame = code.closest('.file-viewer-code-wrap')?.getBoundingClientRect();
      const rect = button.getBoundingClientRect();
      if (!frame || !rect.width || !rect.height || rect.bottom <= frame.top || rect.top >= frame.bottom ||
          rect.right <= frame.left || rect.left >= frame.right) return;
      const value = sourceLines(file.content, start, end);
      if (!value) return;
      event.clipboardData.setData('text/plain', value);
      event.preventDefault();
    };
    document.addEventListener('copy', copy);
    return () => document.removeEventListener('copy', copy);
  }, [interactive, suspended, editingComment, selection, file, start, end, complete, cursor,
    currentSource, commentsReady, context]);

  function add() {
    if (!canAdd || !context) return;
    context.onAdd({ role: 'file', detail: fileQuoteDetail(file.path, start, end), text, turnId: '', messageId: null });
  }

  useEffect(() => {
    if (!context || !canAdd || suspended || editingComment) return;
    function onKey(event: KeyboardEvent) {
      const code = root.current;
      if (!code || code.closest('[inert]') || event.isComposing || event.keyCode === 229 ||
          event.defaultPrevented || event.repeat ||
          (event.target instanceof Element && event.target.closest('.file-find-bar, .file-outline')) ||
          document.activeElement?.closest('.file-find-bar, .file-outline, .source-comments') ||
          getContextMenuRequest()) return;
      const commands = context?.commands;
      if (commands && onSelectionCommands && commands.matches(event)) {
        const panel = code.closest('.file-viewer-panel');
        const focus = document.activeElement;
        if (!panel || !selection || !commands.current() ||
            (focus !== document.body && !panel.contains(focus)) ||
            (event.target instanceof Element && event.target !== document.body && !panel.contains(event.target)) ||
            focus?.closest('input, textarea, [contenteditable=true]')) return;
        // Native text selection can change before selectionchange fires. Never
        // substitute a prior line selection for text in another part of the UI.
        const native = document.getSelection();
        let restoreSelection: (() => void) | undefined;
        if (native && !native.isCollapsed) {
          const range = selectedSourceRange(code);
          if (range?.anchor !== start || range.focus !== end) return;
          // Focusing the filter clears the browser highlight. Retain only
          // endpoints in this source, including backwards selections. A
          // later syntax-highlighting pass may have replaced those nodes.
          const { anchorNode, anchorOffset, focusNode, focusOffset } = native;
          restoreSelection = () => {
            if (!native.isCollapsed || !anchorNode || !focusNode ||
                !code.contains(anchorNode) || !code.contains(focusNode)) return;
            try { native.setBaseAndExtent(anchorNode, anchorOffset, focusNode, focusOffset); }
            catch { /* The complete lines remain visibly selected. */ }
          };
        }
        event.preventDefault();
        event.stopPropagation();
        onSelectionCommands({
          file,
          origin: focus instanceof HTMLElement && panel.contains(focus) ? focus : code,
          description: 'Add ' + (start === end ? 'line ' : 'lines ') + label + ' from the open file',
          current: () => activeSelection.current === selection && code.isConnected && commands.current(),
          restoreSelection,
          add,
        });
        return;
      }
      if (!context?.matches(event)) return;
      event.preventDefault();
      event.stopPropagation();
      add();
    }
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  });

  return (
    <>
      {requestedLine !== undefined && requestedLine > complete && (
        <div className="file-viewer-notice" role="status">
          {requestedLine <= lines.length ? 'Line ' + requestedLine + ' is incomplete in this preview.'
            : 'Line ' + requestedLine + ' is outside ' + (file.truncated ? 'this preview' : 'this file') +
              ' (' + lines.length + (lines.length === 1 ? ' line).' : ' lines).')}
        </div>
      )}
      <div className="file-viewer-code-wrap">
        <div ref={root} className={wrapLines ? 'file-viewer-code is-wrapped' : 'file-viewer-code'}
          role="region" aria-label={'Contents of ' + file.path} aria-description={reference}
          data-source-column={column}
          onCompositionStart={() => { composing.current = true; }}
          onCompositionEnd={() => { composing.current = false; }}
          onBlur={() => { composing.current = false; }}
          onPointerDownCapture={event => {
            if (source && event.target instanceof Element && event.target.closest('.file-viewer-text')) {
              beginSyntaxPointer(event);
            }
          }}
          tabIndex={0} onMouseDown={(event) => {
            if ((event.target as Element).closest('.file-viewer-text')) setSelection(null);
          }}>
          <SourceRows root={root} file={file} lines={lines} tokens={tokens}
            wrapLines={wrapLines} line={selection?.focus ?? jump} followingHit={!!highlight}
            blocked={!!suspended || editingComment} jump={symbolJump}>{rows}</SourceRows>
          {highlight && <FileHighlights find={highlight} tokens={tokens} suspended={suspended} wrapLines={wrapLines} />}
        </div>
      </div>
      {(context || editingComment) && (
        <div className="file-context-bar">
          {context && !editingComment && (
            <>
              <span role="status">
                {problem ?? reference ?? (selection ? (start === end ? 'Line ' : 'Lines ') + label : 'Select text or Shift-click line numbers')}
              </span>
              <button className="button button-quiet" type="button" disabled={!canAdd}
                title={canAdd && context.commands?.shortcut
                  ? 'Find “Add selection to chat” in Commands (' + context.commands.shortcut + ')' : undefined}
                aria-keyshortcuts={context.ariaShortcut} onClick={add}>
                Add to chat {context.shortcut && <kbd>{context.shortcut}</kbd>}
              </button>
            </>
          )}
          {(context?.comments || editingComment) && (
            <SourceComments actions={context?.comments ?? {
                draft: draftOwner, items: [], save: () => 'Wait for the current action to finish.',
              }} file={file} lines={lines} fingerprint={fingerprint}
              range={selection && !incomplete ? { first: start, last: end } : null}
              suspended={suspended || !context?.comments}
              ready={() => !!context?.comments && (commentsReady?.() ?? true)}
              onAdd={(draft, note) => context?.onAdd(draft, note)} onEditing={setEditingComment}
              onLocate={({ first, last }, focus) => {
                setSelection({ anchor: first, focus: last });
                setCursor(first);
                const row = root.current?.querySelector<HTMLElement>('[data-line="' + first + '"]');
                row?.scrollIntoView?.({ block: 'center', inline: 'nearest' });
                if (focus) row?.querySelector('button')?.focus({ preventScroll: true });
              }} />
          )}
        </div>
      )}
    </>
  );
}
