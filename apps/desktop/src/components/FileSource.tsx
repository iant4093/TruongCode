import { memo, PureComponent, useEffect, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState, type MouseEvent, type ReactNode, type Ref, type RefObject } from 'react';
import type { WorkspaceFileContent } from '../contract';
import { splitFileLines } from '../lib/files';
import { validSnapshotColumn } from '../lib/fileSnapshot';
import type { SourcePoint } from '../lib/sourceJumpHistory';
import type { FileFindPosition, FileHit } from '../lib/fileSearch';
import type { SourceEscape } from '../lib/fileViewerKeys';
import type { LinkedLines, SourceFind } from '../lib/fileFindMemory';
import type { FindOverlayRect } from '../lib/findDom';
import { clusterAt, graphemes } from '../lib/grapheme';
import {
  FLAT_SOURCE_LINES, SOURCE_GROUP_SIZE, SOURCE_RUN_SIZE, firstVisible, sourceGroup, sourceRow, sourceRunRange, sourceRuns,
} from '../lib/sourceRanges';
import { pendingSourceReturn, sourceLayout, useSourceViewport } from '../lib/sourceViewport';
import { reviewLanguageForPath, tokenizeLines } from '../lib/reviewHighlight';
import { HighlightedLine, useCodeHighlight } from './CodeTokens';
import { beginSyntaxPointer, useSyntaxPaint } from '../lib/syntaxPointer';
import { fileQuoteDetail, MAX_FILE_CONTEXT_CHARS, type QuoteDraft } from '../lib/messageQuotes';
import { currentSourceComment, type SourceComment, type SourceCommentActions } from '../lib/sourceComments';
import { SourceComments, useSourceFingerprint, type BeginSourceComment } from './SourceComments';
import type { OutlineJump } from './FileOutline';
import { getContextMenuRequest } from './ContextMenu';
import { watchVisibility, windowVisible } from '../lib/visibility';
import { useSourceSelection } from '../lib/sourceSelection';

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
type WrapAnchor = { owner: Element; line: number; offset: number; left: number };
type SourcePaint = {
  layout: WrapAnchor | null;
  selection: SourceSelection | null;
  top?: number;
};

export function keepSourceSelection(event: MouseEvent<HTMLButtonElement>) {
  if (event.button !== 0) return;
  const selection = document.getSelection();
  if (!selection || selection.isCollapsed) return;
  const root = event.currentTarget.closest('.file-viewer-panel, .source-snapshot')?.querySelector('.file-viewer-code');
  if (root?.contains(selection.anchorNode) && root.contains(selection.focusNode)) event.preventDefault();
}

// A group keeps the same owner across wrap changes. Only an offscreen
// unwrapped group can lack individual rows, each exactly one line high.
function rowBounds(root: Element, line: number, count: number) {
  const group = count > FLAT_SOURCE_LINES ? sourceGroup(root, line) : null;
  const row = sourceRow(root, line);
  if (row) {
    const { top, bottom, height } = row.getBoundingClientRect();
    return { owner: group ?? row, top, bottom, height };
  }
  if (!group?.firstElementChild?.classList.contains('file-viewer-run')) return null;
  const rect = group.getBoundingClientRect();
  const offset = (line - 1) % SOURCE_GROUP_SIZE;
  const height = rect.height / Math.min(SOURCE_GROUP_SIZE, count - line + offset + 1);
  const top = rect.top + offset * height;
  return { owner: group, top, bottom: top + height, height };
}

// Read one visible logical line just before the wrap class changes. Prefer a
// selected or requested line only while it is still in view. Find has its own
// exact hit anchor, including horizontal positioning within a very long line.
function wrapAnchor({ root: { current: root }, lines, line }: SourceRowsProps): WrapAnchor | null {
  const scroll = root?.parentElement;
  if (!root || !scroll?.isConnected || !lines.length || root.closest('[hidden], [aria-hidden="true"]')) return null;
  const view = scroll.getBoundingClientRect();
  if (!view.height) return null;
  let anchor = line ?? 1;
  const bounds = (n: number) => rowBounds(root, n, lines.length);
  let row = bounds(anchor);
  if (!row || row.top < view.top || row.top >= view.bottom) {
    anchor = 1 + firstVisible(0, lines.length - 1, i => (bounds(i + 1)?.bottom ?? Infinity) <= view.top + 1);
    row = bounds(anchor);
  }
  return row ? { owner: row.owner, line: anchor, offset: row.top - view.top, left: scroll.scrollLeft } : null;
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
    // WebKit can anchor to a removed cell and shift a restored tab by
    // entire groups despite unchanged dimensions. Only compensate within
    // this commit. Subsequent user input and explicit Find jumps win.
    const top = !wrapLines && !previous.wrapLines && this.props.lines.length > FLAT_SOURCE_LINES &&
      previous.children !== this.props.children ? this.props.root.current?.parentElement?.scrollTop : undefined;
    return layout || selection || top !== undefined ? { layout, selection, top } : null;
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
    const code = this.props.root.current;
    const scroll = code?.parentElement;
    if (scroll && paint?.top !== undefined && scroll.scrollTop !== paint.top) scroll.scrollTop = paint.top;
    const row = layout && code && rowBounds(code, layout.line, this.props.lines.length);
    if (layout && scroll && code && row?.owner === layout.owner) {
      const view = scroll.getBoundingClientRect();
      const scale = scroll.currentCSSZoom || (scroll.offsetWidth && view.width / scroll.offsetWidth) || 1;
      const offset = Math.max(layout.offset, -row.height / 2);
      scroll.scrollTop += (row.top - view.top - offset) / scale;
      // WebKit rounds scrollTop at fractional zoom. Keep the preceding
      // row from becoming the anchor on the next toggle.
      const drift = offset <= 1 ? (rowBounds(code, layout.line, this.props.lines.length)?.top ?? view.top) - view.top : 0;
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
const SOURCE_PAGE_LINES = 20;

// A pinned number stays visible even when a previous Find result left the
// entire destination line behind the gutter. Keep a useful horizontal
// position on long lines and only reset on an explicit gutter gesture.
function revealGutterText(button: HTMLButtonElement) {
  const code = button.closest<HTMLElement>('.file-viewer-code');
  const scroll = code?.parentElement;
  if (!scroll || scroll.scrollLeft <= 0 || code.classList.contains('is-wrapped')) return;
  const text = button.nextElementSibling;
  if (!text?.matches('.file-viewer-text')) return;
  const view = scroll.getBoundingClientRect();
  const bounds = text.getBoundingClientRect();
  if (view.width && bounds.width && bounds.right <= view.left + button.getBoundingClientRect().width) {
    scroll.scrollLeft = 0;
  }
}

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
  const code = sourceRow(root, hit.line)?.querySelector('.file-viewer-text');
  const range = code ? document.createRange() : sourceRunRange(root, hit);
  if (!range || typeof range.getBoundingClientRect !== 'function') return null;
  if (!code) return range;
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

// WebKit can allocate a compositing layer for each sticky row, even far
// offscreen. Watch the stable top-level rows (groups in very large files)
// and keep a full viewport of native sticky gutters ready on either side.
function useGutterWindow(root: RefObject<HTMLDivElement | null>, count: number, wrapLines: boolean) {
  const windowed = !wrapLines && count > 512 && typeof IntersectionObserver === 'function';
  useLayoutEffect(() => {
    const code = root.current;
    if (!windowed || !code?.parentElement) return;
    let current = true;
    const observer = new IntersectionObserver(entries => {
      if (!current) return;
      for (const { target, isIntersecting } of entries) target.toggleAttribute('data-gutter-pin', isIntersecting);
    }, { root: code.parentElement, rootMargin: '100% 0px' });
    for (const row of code.children) {
      if (row.hasAttribute('data-line') || row.hasAttribute('data-source-first')) observer.observe(row);
    }
    return () => {
      current = false;
      observer.disconnect();
    };
  }, [count, root, windowed]);
  return windowed;
}

// The text is always present. Only the gutter buttons and per-line cells
// outside the viewport need to be exchanged for a single, selectable run.
// Measure actual group bounds so fractional zoom and font changes are safe.
function useSourceWindow(root: RefObject<HTMLDivElement | null>, count: number, readOnly: boolean) {
  const [view, setView] = useState({ first: 0, last: 0, focus: 0, anchor: 0, extent: 0, pressed: 0 });
  useLayoutEffect(() => {
    const code = root.current;
    const scroll = code?.parentElement;
    if (!code || !scroll || count <= FLAT_SOURCE_LINES) return;
    const end = Math.ceil(count / SOURCE_GROUP_SIZE) - 1;
    const line = (node: Node | null) => {
      const row = (node instanceof Element ? node : node?.parentElement)?.closest<HTMLElement>('[data-line]');
      return row && code.contains(row) ? Number(row.dataset.line) : 0;
    };
    let frame = 0;
    let pressed = 0;
    const update = () => {
      frame = 0;
      const port = scroll.getBoundingClientRect();
      if (!port.height) return;
      const at = (top: number) => firstVisible(0, end, i =>
        (code.children.item(i)?.getBoundingClientRect().bottom ?? Infinity) <= top);
      const first = at(port.top);
      const last = at(port.bottom);
      // A drag can be in progress before selectionchange arrives. Keep
      // the actual endpoints and focused control alive even then.
      const selection = document.getSelection();
      const focus = line(document.activeElement);
      const anchor = line(selection?.anchorNode ?? null);
      const extent = line(selection?.focusNode ?? null);
      const held = pressed;
      setView(old => old.first === first && old.last === last && old.focus === focus &&
        old.anchor === anchor && old.extent === extent && old.pressed === held ? old :
        { first, last, focus, anchor, extent, pressed: held });
    };
    const schedule = () => { if (!frame) frame = requestAnimationFrame(update); };
    const press = (event: PointerEvent) => { pressed = line(event.target instanceof Node ? event.target : null); };
    const release = () => { pressed = 0; };
    code.addEventListener('pointerdown', press, true);
    window.addEventListener('pointerup', release, true);
    window.addEventListener('pointercancel', release, true);
    window.addEventListener('blur', release);
    scroll.addEventListener('scroll', schedule);
    if (readOnly) document.addEventListener('selectionchange', schedule);
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(schedule);
    observer?.observe(scroll);
    observer?.observe(code);
    window.addEventListener('resize', schedule);
    schedule();
    return () => {
      code.removeEventListener('pointerdown', press, true);
      window.removeEventListener('pointerup', release, true);
      window.removeEventListener('pointercancel', release, true);
      window.removeEventListener('blur', release);
      scroll.removeEventListener('scroll', schedule);
      if (readOnly) document.removeEventListener('selectionchange', schedule);
      observer?.disconnect();
      window.removeEventListener('resize', schedule);
      cancelAnimationFrame(frame);
    };
  }, [root, count, readOnly]);
  return view;
}

function sourceGroups(lines: readonly string[]) {
  if (lines.length <= FLAT_SOURCE_LINES) return null;
  const groups = [];
  for (let i = 0; i < lines.length; i += SOURCE_GROUP_SIZE) {
    const rows = lines.slice(i, i + SOURCE_GROUP_SIZE);
    const text = rows.join('\n');
    // A longer run would reintroduce WebKit's Range offset limit.
    const run = text.length <= SOURCE_RUN_SIZE ? (
      <div className="file-viewer-run">
        <span aria-hidden="true" className="file-viewer-ln">{rows.map((_, j) => i + j + 1).join('\n')}</span>
        <code className="file-viewer-text" data-source-run="">{text}{rows.at(-1) === '' && <br aria-hidden="true" />}</code>
      </div>
    ) : null;
    groups.push({ rows, run });
  }
  return groups;
}

/** Only the active occurrence moves the file scroller. Keep other highlights
 * passive and bound the work for extremely dense/minified sources. */
function FileHighlights({ find, tokens, suspended, wrapLines, read, canFollow }: {
  read: symbol;
  canFollow: () => boolean;
  find: FileFindPosition;
  tokens: ReturnType<typeof tokenizeLines>;
  suspended?: boolean;
  wrapLines: boolean;
}) {
  const layer = useRef<HTMLDivElement>(null);
  const last = useRef<{
    find: FileFindPosition; read: symbol; wrapLines: boolean;
    width: number; height: number; scale: number; visible: boolean;
  } | null>(null);
  const allowed = useRef(canFollow);
  useLayoutEffect(() => { allowed.current = canFollow; });
  const [rects, setRects] = useState<FindOverlayRect[]>([]);
  useLayoutEffect(() => {
    const root = layer.current?.parentElement;
    const scroll = root?.parentElement;
    if (!root || !scroll || suspended) return;
    const { hits, current } = find;
    const range = (index: number) => hitRange(root, hits.at(index)!);
    const bounds = (index: number) => range(index)?.getBoundingClientRect();
    const limit = 768;
    const redraw = (paint = true) => {
      const viewport = scroll.getBoundingClientRect();
      const scale = scroll.currentCSSZoom || (scroll.offsetWidth && viewport.width / scroll.offsetWidth) || 1;
      const active = bounds(current);
      // The pinned gutter occludes the left edge of an unwrapped match.
      // Measure its actual width, including compact layouts and CSS zoom.
      const gutter = wrapLines ? 0 : root.querySelector('.file-viewer-ln')?.getBoundingClientRect().width ?? 0;
      const visibleLeft = viewport.left + gutter;
      const prior = last.current;
      const resized = prior && (prior.width !== viewport.width || prior.height !== viewport.height ||
        prior.scale !== scale || prior.wrapLines !== wrapLines);
      // Keep following a visible occurrence through reflow. Scrolling it
      // away, selecting text or changing the read explicitly breaks that link.
      const follow = resized && prior.read === read && prior.visible && allowed.current() &&
        windowVisible() && !root.closest('[hidden], [inert], [aria-hidden="true"]') &&
        document.getSelection()?.isCollapsed !== false;
      const needsMove = active && (active.top < viewport.top - 1 || active.bottom > viewport.bottom + 1 ||
        active.left < visibleLeft - 1 || active.right > viewport.right + 1);
      const reveal = active && !find.passive && (prior?.find !== find || (follow && needsMove));
      if (reveal) {
        if (active.top < viewport.top + 6 || active.bottom > viewport.bottom - 6) {
          scroll.scrollTop += (active.top - viewport.top - Math.max(8, (viewport.height - active.height) / 2)) / scale;
        }
        if (!wrapLines && (active.left < visibleLeft + 6 || active.right > viewport.right - 6)) {
          scroll.scrollLeft += (active.left - visibleLeft - Math.max(12, (viewport.width - gutter - active.width) / 2)) / scale;
        }
      }
      const at = reveal ? bounds(current) : active;
      last.current = {
        find, read, wrapLines, width: viewport.width, height: viewport.height, scale,
        visible: !!at && at.width > 0 && at.height > 0 && at.bottom > viewport.top && at.top < viewport.bottom &&
          at.right > visibleLeft && at.left < viewport.right,
      };
      // Sparse unwrapped hits use fixed coordinates. Scrolling only updates
      // the active hit's visibility, without rebuilding the other rectangles.
      if (!paint && !resized) return;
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
          i = firstVisible(i, rowEnd, (j) => (bounds(j)?.right ?? Infinity) < visibleLeft);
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
    let repaint = false;
    let live = true;
    const schedule = (paint: boolean) => {
      if (!live) return;
      repaint ||= paint;
      if (!frame) frame = requestAnimationFrame(() => {
        frame = 0;
        redraw(repaint);
        repaint = false;
      });
    };
    const moved = () => schedule(hits.count > limit || wrapLines);
    scroll.addEventListener('scroll', moved);
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(() => schedule(true));
    observer?.observe(scroll);
    observer?.observe(root);
    return () => {
      live = false;
      scroll.removeEventListener('scroll', moved);
      observer?.disconnect();
      cancelAnimationFrame(frame);
    };
  }, [find, tokens, suspended, wrapLines, read]);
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
    if (!line) return 0;
    const number = Number(line.dataset.line);
    return sourceRow(root, number) === line ? number : 0;
  }
  const anchor = row(range.startContainer);
  const end = row(range.endContainer);
  if (!anchor || !end) return null;
  let focus = end;
  if (end > anchor && range.endOffset === 0) {
    // Zero in a later syntax token is inside this line. Only exclude an
    // endpoint at the very beginning of the line, before its first token.
    const last = sourceRow(root, end)?.querySelector('.file-viewer-text');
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
  onSelectionCommands, symbolJump, onCommentOpen, passiveJump, tabReference, currentSource, sourceEscape,
  readRevision, refreshing, tabPosition, sameReadAfterMove, focusCursor, captureLocation,
}: {
  file: WorkspaceFileContent;
  context?: FileContextActions;
  symbolJump?: OutlineJump;
  onCommentOpen?: (open: boolean) => void;
  /** In the dock, scroll to the source but let the caller transfer focus. */
  passiveJump?: boolean;
  tabReference?: SourceFind['reference'];
  tabPosition?: { left: number; top: number };
  currentSource?: () => boolean;
  sameReadAfterMove?: () => boolean;
  sourceEscape?: Ref<SourceEscape>;
  focusCursor?: Ref<() => boolean>;
  captureLocation?: Ref<() => SourcePoint | undefined>;
  readRevision?: number;
  refreshing?: boolean;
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
  // A verified marker can correct the restored viewport after reflow.
  // It never moves focus, changes the cursor or creates a selection.
  const pendingReturn = useRef<ReturnType<typeof pendingSourceReturn>>(undefined);
  const tab = useMemo(() => Symbol(), [tabReference]);
  const [returned, setReturned] = useState<{ owner: symbol; lines: LinkedLines }>();
  const linked = returned?.owner === tab && !suspended && !fromOutline && !selection
    ? returned.lines : undefined;
  const target = requestedLine ?? linked?.line;
  const targetEnd = initialEndLine ?? linked?.endLine;
  useLayoutEffect(() => {
    const code = root.current;
    if (!tabReference || !code) return;
    return () => tabReference.capture?.(line => sourceLayout(code, line));
  }, [tabReference]);
  useLayoutEffect(() => {
    if (!tabReference || suspended || !currentSource?.()) return;
    if (initialLine !== undefined) {
      const text = lines[initialLine - 1];
      // Store a position only if this read has that exact UTF-16 offset.
      // Only the visual highlight can expand a split grapheme.
      if (initialLine > complete || (initialColumn !== undefined && (!text || initialColumn > text.length ||
          /[\uDC00-\uDFFF]/.test(text.charAt(initialColumn - 1))))) {
        tabReference.forget();
      } else tabReference.remember(initialLine, initialEndLine, initialColumn);
      return;
    }
    let disposed = false;
    const pending = root.current && tabPosition ? pendingSourceReturn(root.current) : undefined;
    pendingReturn.current = pending;
    void tabReference.restore().then(saved => {
      if (disposed || !saved || !currentSource() || !root.current?.isConnected ||
          root.current.closest('[inert],[hidden],[aria-hidden="true"]') || selectedSourceRange(root.current)) {
        pending?.cancel();
        return;
      }
      setReturned({ owner: tab, lines: saved });
    });
    return () => { disposed = true; pending?.cancel(); };
  }, []);
  useLayoutEffect(() => {
    if (tabReference && selection) {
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
  const start = selection ? Math.min(selection.anchor, selection.focus) : 0;
  const end = selection ? Math.max(selection.anchor, selection.focus) : 0;
  const label = start === end ? String(start) : start + '–' + end;
  const textSelected = !!selection && !selection.gutterFile;
  const exactSelection = textSelected && !file.truncated;
  const text = useMemo(() => start ? lines.slice(start - 1, end).join('\n') : '', [lines, start, end]);
  const incomplete = file.truncated && end === lines.length && !file.content.endsWith('\n');
  const problem = !selection ? null
    : incomplete ? 'The last line is incomplete. Select earlier lines.'
    : !text.trim() ? 'Select lines containing text to add to chat.'
    : text.length > MAX_FILE_CONTEXT_CHARS * 2 || Array.from(text).length > MAX_FILE_CONTEXT_CHARS
      ? exactSelection ? 'Whole lines exceed the limit. Select up to 12,000 characters and press Shift+F10.'
        : 'Select up to 12,000 characters to add to chat.'
    : null;
  const interactive = context !== undefined;
  const canAdd = Boolean(interactive && selection && !problem && !suspended && !refreshing && commentsReady?.() !== false);
  // An explicit Refresh retires the old range immediately. A successful
  // background read also replaces its ticket, even for identical bytes.
  // A standalone source has no read owner. Equivalent props during Find
  // or syntax painting must leave its native selection intact.
  const read = useMemo(() => Symbol(), [
    currentSource ? file : null, file.path, file.content, file.size, file.mtime_ms, file.truncated,
    file.copy_ticket, readRevision, refreshing, context?.comments?.project?.owner,
  ]);
  const activeRead = useRef<{ id: symbol; available: () => boolean } | null>(null);
  useLayoutEffect(() => {
    // Memoized row callbacks need the latest pending-read flag. A request
    // can start before React has disabled the displayed controls.
    activeRead.current = { id: read, available: () => !suspended && !refreshing && !!root.current?.isConnected &&
      windowVisible() && currentSource?.() !== false && commentsReady?.() !== false };
    return () => { activeRead.current = null; };
  });
  function currentRead() {
    return activeRead.current?.id === read && activeRead.current.available();
  }
  useSourceViewport(root, read, !suspended && !refreshing && !editingComment, wrapLines,
    button => currentRead() && (button ? !!gutterLine(button) && !!sameGutterOwner() : !!sourceReady()));

  useLayoutEffect(() => {
    if (!returned) return;
    const pending = pendingReturn.current;
    pendingReturn.current = undefined;
    if (linked?.layout && tabPosition && !find && currentRead() && sourceReady()) {
      pending?.restore(linked.line, linked.layout, tabPosition);
    } else pending?.cancel();
  }, [returned]);

  // Jump once on opening. A subsequent disk refresh or a selection must
  // never move keyboard focus back to this line or silently quote it.
  useLayoutEffect(() => {
    if (!jump) return;
    const row = sourceRow(root.current, jump);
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
    if (symbolJump.rememberLine && (!currentRead() || symbolJump.line > complete)) return;
    const row = sourceRow(root.current, symbolJump.line);
    if (!row) return;
    if (symbolJump.clearSelection) {
      // A confirmed definition or line jump retires the old selection.
      // Never leave Add to chat armed on the previous location.
      if (root.current && selectedSourceRange(root.current)) document.getSelection()?.removeAllRanges();
      setSelection(null);
    }
    // Replace any linked range with a single passive line. A symbol
    // lookup must not revive the previous reference on a later tab visit.
    if (tabReference) {
      setReturned(undefined);
      if (symbolJump.rememberLine) tabReference.remember(symbolJump.line);
      else tabReference.forget();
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
  const activeSelection = useRef<SourceRange | null>(null);
  const selectionOwner = useRef<{
    selection: SourceRange; read: symbol; current?: () => boolean; afterMove?: () => boolean;
  } | null>(null);
  useLayoutEffect(() => {
    // A replacement snapshot can have the same path, text and line numbers.
    selectionOwner.current = selection ? { selection, read, current: currentSource, afterMove: sameReadAfterMove } : null;
  }, [selection]);
  const previousRead = useRef(read);
  useLayoutEffect(() => {
    const replaced = previousRead.current !== read;
    previousRead.current = read;
    if (!replaced) {
      const owner = selectionOwner.current;
      if (!selection || !owner) return;
      if (suspended) owner.afterMove = undefined;
      if (!currentRead()) return;
      if (owner.current?.() !== false) {
        owner.afterMove = sameReadAfterMove;
        return;
      }
      // A tab move changes the command owner but neither the read nor
      // the DOM. Keep only an uninterrupted range still in this source.
      if (owner.selection === selection && owner.read === read && owner.afterMove?.() &&
          root.current && sourceReady()) {
        const native = selectedSourceRange(root.current);
        if (selection.gutterFile === file || (native?.anchor === start && native.focus === end)) {
          selectionOwner.current = { selection, read, current: currentSource, afterMove: sameReadAfterMove };
          return;
        }
      }
    }
    // Keep the source and any comment editor mounted. Only retire ranges
    // from this code surface, never a field selection or another pane.
    if (root.current && selectedSourceRange(root.current)) document.getSelection()?.removeAllRanges();
    activeSelection.current = null;
    setSelection(null);
    if (selection && !fromOutline) {
      setRequestedLine(undefined);
      setReturned(undefined);
      setColumn(undefined);
    }
  });
  useLayoutEffect(() => {
    activeSelection.current = canAdd && !editingComment ? selection : null;
    // The range belongs to this component. Invalidate a pending command
    // immediately even when a selection update does not re-render the viewer.
    onSelectionCommands?.(null);
    return () => { activeSelection.current = null; };
  }, [canAdd, selection, editingComment]);
  const notes = context?.comments?.items;
  const beginComment = useRef<BeginSourceComment>(null);
  const hasComments = !!context?.comments;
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
      if (!root.current || !currentRead()) return;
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
  }, [interactive, suspended, tabReference, fromOutline, read]);

  // Restoring a note can target a group that hasn't yet been expanded.
  // Locate only after painting this exact selection in the same snapshot.
  function locateNote(first: number, focus: boolean) {
    const row = sourceRow(root.current, first);
    row?.scrollIntoView?.({ block: 'center', inline: 'nearest' });
    if (focus) row?.querySelector('button')?.focus({ preventScroll: true });
    return !!row;
  }
  const pendingNote = useRef<{ file: WorkspaceFileContent; range: SourceRange; focus: boolean } | null>(null);
  useLayoutEffect(() => {
    const note = pendingNote.current;
    pendingNote.current = null;
    if (!note || note.file !== file || note.range !== selection || suspended || !context?.comments ||
        commentsReady?.() === false || currentSource?.() === false) return;
    locateNote(note.range.anchor, note.focus);
  }, [file, selection, suspended]);

  const groups = useMemo(() => sourceGroups(lines), [lines]);
  const windowGutter = useGutterWindow(root, lines.length, wrapLines);
  // Keep tracking while wrapped, including in a read-only worker. Switching
  // back must retain the native selection even when there is no gutter
  // selection. A scroll alone must not rebuild the fully wrapped source.
  const viewport = useSourceWindow(root, lines.length, !interactive);
  const view = wrapLines ? null : viewport;
  const activeHit = highlight?.hits.at(highlight.current)?.line;
  const symbol = symbolJump?.file === file ? symbolJump.line : undefined;

  function gutterLine(target: EventTarget | null) {
    if (!(target instanceof HTMLButtonElement) || !target.matches('.file-viewer-ln') ||
        !target.isConnected || target.closest('[hidden], [inert], [aria-hidden="true"]')) return 0;
    const line = Number(target.parentElement?.dataset.line);
    return sourceRow(root.current, line)?.querySelector('button') === target ? line : 0;
  }
  function sourceReady() {
    const code = root.current;
    return code?.isConnected && !code.closest('[hidden], [inert], [aria-hidden="true"]') &&
      !suspended && !editingComment && !composing.current &&
      windowVisible() && !getContextMenuRequest() && currentSource?.() !== false &&
      !Array.from(document.querySelectorAll('dialog[open], [aria-modal="true"]')).some(d => !d.contains(code));
  }
  function gutterReady() {
    return interactive && !refreshing && sourceReady() && commentsReady?.() !== false;
  }
  function sameGutterOwner() {
    return gutterReady() && context?.comments?.project?.current() !== false;
  }

  // A verified passive link remains a marker on load. The first explicit
  // transfer may choose it, then this read's own navigation takes priority.
  const [navigatedRead, setNavigatedRead] = useState<symbol>();
  const entryLine = navigatedRead !== read && linked && jump ? jump : cursor;
  // Keep the lookup coordinate available to F12 on a verified tab return.
  // A passive return must not replay the initial scroll or paint a new hit.
  const entryColumn = column ?? (jump === entryLine && !find ? linked?.column : undefined);

  // Keep only a visible position from this read. Measure at activation,
  // since either axis can scroll without rerendering the source. A dormant
  // Find query must not replace the user's current viewport.
  useImperativeHandle(captureLocation, () => () => {
    const code = root.current;
    const scroll = code?.parentElement;
    if (!code || !scroll || !currentRead() || !sourceReady()) return;
    const view = scroll.getBoundingClientRect();
    if (!view.width || !view.height) return;
    const visible = (line: number) => {
      const rect = sourceRow(code, line)?.getBoundingClientRect();
      return rect && rect.height > 0 && rect.bottom > view.top && rect.top < view.bottom;
    };
    const native = code.ownerDocument.getSelection();
    const selecting = native && !native.isCollapsed &&
      (code.contains(native.anchorNode) || code.contains(native.focusNode));
    if (selection || selecting) {
      const owner = selectionOwner.current;
      if (selection && (owner?.read !== read || owner.selection !== selection || owner.current?.() === false)) return;
      const range = selecting ? selectedSourceRange(code) : selection?.gutterFile === file ? selection : null;
      if (!range) return;
      const first = Math.min(range.anchor, range.focus);
      const last = Math.max(range.anchor, range.focus);
      if (last <= complete && (visible(first) || visible(last))) return { line: first, endLine: last };
      return;
    }
    if (highlight) {
      const hit = highlight.hits.at(highlight.current);
      if (!hit || highlight.passive || hit.line > complete || (!find && jump !== entryLine)) return;
      const at = find ? hit.start + 1 : column;
      const text = lines[hit.line - 1];
      if (!at || !validSnapshotColumn(text, at)) return;
      // The start glyph, not a bounding box covering multiple wrapped
      // rows, must still be visible beyond the pinned line numbers.
      const glyph = find ? columnPosition(text, hit.line, at)?.hits.at(0) : hit;
      const rect = glyph && hitRange(code, glyph)?.getBoundingClientRect();
      const gutter = wrapLines ? 0 : code.querySelector('.file-viewer-ln')?.getBoundingClientRect().width ?? 0;
      if (rect && rect.width > 0 && rect.height > 0 && rect.bottom > view.top && rect.top < view.bottom &&
          rect.right > view.left + gutter && rect.left < view.right) return { line: hit.line, column: at };
      return;
    }
    if (jump && entryLine === jump && referenceEnd && visible(jump)) return { line: jump, endLine: referenceEnd };
  });

  // The selected tab can return to the roving gutter without replaying a
  // link, selecting a line or searching the DOM for a virtualized row.
  useImperativeHandle(focusCursor, () => () => {
    const frame = root.current?.parentElement;
    if (!frame || !currentRead() || !gutterReady() || !document.hasFocus()) return false;
    const bounds = frame.getBoundingClientRect();
    if (!bounds.width || !bounds.height || bounds.bottom <= 0 || bounds.right <= 0 ||
        bounds.top >= window.innerHeight || bounds.left >= window.innerWidth) return false;
    const target = sourceRow(root.current, entryLine)?.querySelector('button');
    if (!target || gutterLine(target) !== entryLine || getComputedStyle(target).visibility !== 'visible' ||
        (entryLine === cursor ? target.tabIndex !== 0 : !target.parentElement?.hasAttribute('data-jump'))) return false;
    target.focus({ preventScroll: true });
    if (document.activeElement !== target || !currentRead()) return false;
    setNavigatedRead(read);
    setCursor(entryLine);
    target.scrollIntoView?.({ block: 'nearest', inline: 'nearest', behavior: 'instant' });
    revealGutterText(target);
    return true;
  });

  // Let the viewer handle an unselected file and all its other controls.
  // A focused range belongs to this mounted source alone, including a
  // native text selection in a read-only file with no composer actions.
  useImperativeHandle(sourceEscape, () => event => {
    const code = root.current;
    const focus = document.activeElement;
    if (!code || !code.contains(focus)) return false;
    if (composing.current) return true;
    const native = document.getSelection();
    const selected = native && !native.isCollapsed;
    if (!selected && !selection) return false;
    if (event.target !== focus || !sourceReady() || !document.hasFocus()) return true;
    if (selected && !selectedSourceRange(code)) return false;
    const owner = selectionOwner.current;
    if (selection && (owner?.read !== read || owner.current?.() === false)) return false;
    event.preventDefault();
    event.stopPropagation();
    if (selected) native.removeAllRanges();
    activeSelection.current = null;
    setSelection(null);
    if (!fromOutline) setRequestedLine(undefined);
    setReturned(undefined);
    setColumn(undefined);
    return true;
  });

  // Keep native text selection and mouse hit testing. Capturing the pointer
  // on the first number would retarget a release outside to that same button.
  const cancelGutter = useRef<(() => void) | null>(null);
  const skipGutterClick = useRef(false);
  useLayoutEffect(() => () => cancelGutter.current?.(),
    [file, cursor, selection, wrapLines, interactive, suspended, editingComment]);
  useLayoutEffect(() => {
    if (cancelGutter.current && !sameGutterOwner()) cancelGutter.current();
  });
  function pressGutter(event: React.PointerEvent<HTMLDivElement>) {
    cancelGutter.current?.();
    skipGutterClick.current = false;
    // The open editor can reattach a draft via a click or Shift-click.
    if (editingComment) return;
    const button = event.target;
    const first = gutterLine(button);
    if (!first || event.pointerType !== 'mouse' || !event.isPrimary || event.button !== 0 ||
        event.buttons !== 1 || event.ctrlKey || event.metaKey || event.altKey) return;
    // A cancelled press can still generate a compatibility click.
    skipGutterClick.current = true;
    if (event.defaultPrevented || !sameGutterOwner()) return;
    const { pointerId, clientY, shiftKey } = event;
    const anchor = shiftKey ? selection?.anchor ?? cursor : first;
    const controller = new AbortController();
    const options = { capture: true, signal: controller.signal };
    const cancel = () => {
      controller.abort();
      stopWatching();
      cancelGutter.current = null;
    };
    const stopWatching = watchVisibility(cancel);
    cancelGutter.current = cancel;
    let movedTo: EventTarget | null = null;
    window.addEventListener('pointermove', move => {
      if (move.pointerId !== pointerId) return;
      if (move.buttons !== 1) cancel();
      // After scrolling, a different row can occupy the original pixel.
      else if (movedTo || Math.abs(move.clientY - clientY) >= 3) movedTo = move.target;
    }, options);
    window.addEventListener('pointerup', up => {
      if (up.pointerId !== pointerId) return;
      cancel();
      const target = up.target;
      if (up.defaultPrevented || up.button !== 0 || up.buttons !== 0 || up.pointerType !== 'mouse' ||
          !up.isPrimary || up.ctrlKey || up.metaKey || up.altKey || !sameGutterOwner() ||
          gutterLine(button) !== first || !(target instanceof HTMLButtonElement)) return;
      const next = gutterLine(target);
      if (!next) return;
      if (button === target) {
        skipGutterClick.current = false;
        return;
      }
      if (target !== movedTo || !document.hasFocus() || document.getSelection()?.isCollapsed === false ||
          (document.activeElement !== button && document.activeElement !== document.body)) return;
      setSelection({ anchor, focus: next, gutterFile: file });
      setCursor(next);
      target.focus({ preventScroll: true });
      revealGutterText(target);
    }, options);
    window.addEventListener('pointerout', out => { if (!out.relatedTarget) cancel(); }, options);
    window.addEventListener('blur', cancel, { signal: controller.signal });
    for (const name of ['pointerdown', 'pointercancel', 'lostpointercapture', 'contextmenu', 'keydown']) {
      window.addEventListener(name, cancel, options);
    }
  }

  // Handle the live owner at the region, without rebuilding memoized rows
  // every time the workbench replaces its callbacks.
  function gutterKey(event: React.KeyboardEvent<HTMLDivElement>) {
    const button = event.target;
    const arrow = event.key === 'ArrowUp' || event.key === 'ArrowDown';
    const comment = event.key === 'c' || event.key === 'C';
    if (!arrow && event.shiftKey) return;
    if (!arrow && !comment && !['PageUp', 'PageDown', 'Home', 'End'].includes(event.key)) return;
    if (event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey || event.getModifierState('AltGraph') ||
        event.nativeEvent.isComposing || event.keyCode === 229 ||
        !(comment ? sameGutterOwner() : gutterReady())) return;
    const line = gutterLine(button);
    const active = document.activeElement;
    // A gutter click can leave focus on the body in WebKit. Keep existing
    // arrow extensions on that cursor, but never take over another control.
    if (!line || (active !== button && !(arrow && active === document.body && line === cursor))) return;
    if (comment) {
      const code = root.current;
      const frame = code?.parentElement;
      if (!code || !frame || event.repeat || !hasComments || !document.hasFocus() ||
          !(button instanceof HTMLButtonElement) || getComputedStyle(button).visibility !== 'visible') return;
      const view = frame.getBoundingClientRect();
      const rect = button.getBoundingClientRect();
      if (!rect.width || !rect.height || rect.bottom <= view.top || rect.top >= view.bottom ||
          rect.right <= view.left || rect.left >= view.right) return;
      const selected = start <= line && line <= end;
      if (line > complete || (selected && (incomplete || (selection?.gutterFile && selection.gutterFile !== file)))) return;
      if (document.getSelection()?.isCollapsed === false) {
        const native = selectedSourceRange(code);
        if (!selected || native?.anchor !== start || native.focus !== end) return;
      }
      if (beginComment.current?.(selected ? { first: start, last: end } : { first: line, last: line })) {
        event.preventDefault();
        event.stopPropagation();
      }
      return;
    }
    const step = arrow ? 1 : SOURCE_PAGE_LINES;
    const next = event.key === 'Home' ? 1 : event.key === 'End' ? lines.length :
      event.key === 'ArrowUp' || event.key === 'PageUp' ? Math.max(1, line - step) : Math.min(lines.length, line + step);
    const target = sourceRow(root.current, next)?.querySelector('button');
    if (!target) return;
    event.preventDefault();
    if (event.shiftKey && next !== line) {
      setSelection({ anchor: selection?.anchor ?? line, focus: next, gutterFile: file });
    }
    setNavigatedRead(read);
    setCursor(next);
    target.focus({ preventScroll: true });
    // A second Home/End can have the same focus after a wheel scroll.
    target.scrollIntoView?.({ block: 'nearest', inline: 'nearest', behavior: 'instant' });
    revealGutterText(target);
  }

  // App also renders while the agent streams. Reuse the source rows until
  // a line or selection changes, even if the toolbar callbacks are replaced.
  const rows = useMemo(() => {
    function select(line: number, extend: boolean, button: HTMLButtonElement) {
      if (!currentRead()) return;
      revealGutterText(button);
      setSelection({ anchor: extend ? selection?.anchor ?? cursor : line, focus: line, gutterFile: file });
      setCursor(line);
    }
    function renderLine(line: string, index: number) {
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
                'Select line · Drag or Shift-click to extend' + (hasComments && number <= complete ? ' · C to comment' : '')}
              data-source-comments={count}
              aria-label={'Select line ' + number}
              aria-description={count ? count + (count === 1 ? ' comment' : ' comments') +
                (number === jump && reference ? '. ' + reference : '') : number === jump ? reference : undefined}
              aria-pressed={selected}
              aria-keyshortcuts={cursor === number ? 'Home End PageUp PageDown Shift+ArrowUp Shift+ArrowDown' +
                (hasComments && number <= complete ? ' C' : '') : undefined}
              tabIndex={cursor === number ? 0 : -1}
              onClick={(event) => select(number, event.shiftKey, event.currentTarget)}
            >{number}</button>
          ) : (
            <span className="file-viewer-ln" aria-hidden="true">{number}</span>
          )}
          <code className="file-viewer-text">
            {/* Both engines omit empty flex cells from native text selection.
                A real line break preserves the gap without adding a character
                to the source or intercepting a copy outside this selection. */}
            {!line && lines.length > 1 ? <br aria-hidden="true" /> :
              tokens?.[index]?.length ? <HighlightedLine segments={tokens[index]} /> :
              line.length > SOURCE_RUN_SIZE ? <LongSourceLine line={line} /> : line}
          </code>
        </div>
      );
    }
    if (!groups) return lines.map(renderLine);
    // Keep both document ends, the next keyboard step in either direction,
    // and only the boundaries of an arbitrarily large selection.
    const live = new Set([1, lines.length, cursor - SOURCE_PAGE_LINES, cursor, cursor + SOURCE_PAGE_LINES, start, end, jump, symbol,
      activeHit, view?.focus, view?.anchor, view?.extent, view?.pressed]
      .map(n => n ? Math.floor((n - 1) / SOURCE_GROUP_SIZE) : -1));
    return groups.map(({ rows, run }, index) => {
      const offset = index * SOURCE_GROUP_SIZE;
      const near = view && index >= view.first - 1 && index <= view.last + 1;
      return (
        <div key={offset} data-source-first={offset + 1}>
          {run && view && !near && !live.has(index) ? run :
            rows.map((line, i) => renderLine(line, offset + i))}
        </div>
      );
    });
  }, [file, lines, tokens, interactive, cursor, selection, start, end, jump, fromOutline, referenceEnd, reference,
    markers, view, groups, activeHit, symbol, hasComments, complete, read]);

  useSourceSelection({
    root, file, lines, blocked: !!suspended || editingComment,
    current: () => !composing.current && currentSource?.() === true && commentsReady?.() !== false &&
      context?.comments?.project?.current() !== false,
    // A short passage may fit even when its surrounding line would exceed
    // the context limit. Keep the same read and selection ownership checks.
    quote: context && exactSelection && !refreshing ? (first, last, text) => {
      if (first !== start || last !== end || !ownsSelection()) return;
      context.onAdd({ role: 'file', detail: fileQuoteDetail(file.path, first, last), text, turnId: '', messageId: null });
    } : undefined,
    gutter: target => {
      const row = target.closest<HTMLElement>('.file-viewer-line[data-selected]');
      if (!row || selection?.gutterFile !== file || start < 1 || end > complete ||
          sourceRow(root.current, Number(row.dataset.line)) !== row) return null;
      return sourceLines(file.content, start, end);
    },
  });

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

  function ownsSelection() {
    const owner = selectionOwner.current;
    // Also check the initiating render. A retained range does not renew
    // a command captured before an order change.
    return !!owner && owner.selection === selection && currentRead() && owner.read === read &&
      currentSource?.() !== false && owner.current?.() !== false;
  }
  function currentSelection() {
    return activeSelection.current === selection && ownsSelection();
  }
  function add() {
    if (!canAdd || !context || !currentSelection()) return;
    context.onAdd({ role: 'file', detail: fileQuoteDetail(file.path, start, end), text, turnId: '', messageId: null });
  }

  useEffect(() => {
    if (!context || !canAdd || suspended || editingComment) return;
    function onKey(event: KeyboardEvent) {
      const code = root.current;
      if (!code || code.closest('[inert]') || !currentSelection() || event.isComposing || event.keyCode === 229 ||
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
          current: () => currentSelection() && commands.current(),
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

  const rangeLabel = (start === end ? 'Line ' : 'Lines ') + label +
    (textSelected ? (start === end ? ' · whole line' : ' · whole lines') : '');
  const addTitle = canAdd ? [
    'Add complete lines to chat.',
    exactSelection && 'For highlighted text only, use the selection menu (Shift+F10).',
    context?.commands?.shortcut && 'Find “Add selection to chat” in Commands (' + context.commands.shortcut + ')',
  ].filter(Boolean).join(' ') : undefined;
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
          data-source-cursor={selection?.focus ?? (find && activeHit) ?? entryLine}
          data-gutter-window={windowGutter || undefined}
          role="region" aria-label={'Contents of ' + file.path} aria-description={reference}
          data-source-column={entryColumn}
          onKeyDown={gutterKey}
          onCompositionStart={() => { composing.current = true; }}
          onCompositionEnd={() => { composing.current = false; }}
          onBlur={() => { composing.current = false; }}
          onClickCapture={event => {
            if (skipGutterClick.current && event.detail && event.target instanceof HTMLButtonElement &&
                event.target.matches('.file-viewer-ln')) {
              event.preventDefault();
              event.stopPropagation();
            }
          }}
          onPointerDownCapture={event => {
            pressGutter(event);
            if (source && event.target instanceof Element && event.target.closest('.file-viewer-text')) {
              beginSyntaxPointer(event);
            }
          }}
          tabIndex={0} onMouseDown={(event) => {
            if (event.button === 0 && (event.target as Element).closest('.file-viewer-text')) setSelection(null);
          }}>
          <SourceRows root={root} file={file} lines={lines} tokens={tokens}
            wrapLines={wrapLines} line={selection?.focus ?? jump} followingHit={!!highlight}
            blocked={!!suspended || editingComment} jump={symbolJump}>{rows}</SourceRows>
          {highlight && <FileHighlights find={highlight} tokens={tokens} suspended={suspended} wrapLines={wrapLines}
            read={read} canFollow={() => !selection && !editingComment && !refreshing && currentSource?.() !== false} />}
        </div>
      </div>
      {(context || editingComment) && (
        <div className="file-context-bar">
          {context && !editingComment && (
            <>
              <span role="status">
                {problem ?? reference ?? (selection ? rangeLabel : 'Select text or Shift-click line numbers')}
              </span>
              <button key={readRevision} className="button button-quiet" type="button" disabled={!canAdd}
                title={addTitle}
                aria-keyshortcuts={context.ariaShortcut} onClick={() => { if (sourceReady()) add(); }}>
                Add to chat {context.shortcut && <kbd>{context.shortcut}</kbd>}
              </button>
            </>
          )}
          {(context?.comments || editingComment) && (
            <SourceComments actions={context?.comments ?? {
                draft: draftOwner, items: [], save: () => 'Wait for the current action to finish.',
              }} file={file} lines={lines} fingerprint={fingerprint} beginComment={beginComment}
              range={selection && !incomplete ? { first: start, last: end } : null}
              suspended={suspended || !context?.comments}
              ready={() => !!context?.comments && (commentsReady?.() ?? true)}
              onAdd={(draft, note) => { if (currentRead()) context?.onAdd(draft, note); }} onEditing={setEditingComment}
              onLocate={({ first, last }, focus) => {
                const range = { anchor: first, focus: last };
                setSelection(range);
                setCursor(first);
                if (!locateNote(first, focus)) pendingNote.current = { file, range, focus };
              }} />
          )}
        </div>
      )}
    </>
  );
}
