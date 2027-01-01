import { useLayoutEffect, useRef, type RefObject } from 'react';
import { Copy, Quote, TextSelect } from 'lucide-react';
import type { WorkspaceFileContent } from '../contract';
import { getContextMenuRequest, hideContextMenu, showContextMenu } from '../components/ContextMenu';
import { copyToClipboard } from './clipboard';
import { pointFromElement } from './fieldEdit';
import { previewKindByExtension } from './fileKind';
import { completeFileText } from './filePathCopy';
import { clusterAt, graphemes } from './grapheme';
import { MAX_FILE_CONTEXT_CHARS } from './messageQuotes';
import { sourceRow } from './sourceRanges';
import { emitToast } from './toastBus';
import { watchVisibility, windowVisible } from './visibility';

// Select from the first code cell to the last, never the viewer toolbar,
// transcript, gutter or an identically named source in another pane.
function cell(root: HTMLElement, line: number) {
  return sourceRow(root, line)?.querySelector<HTMLElement>('code.file-viewer-text');
}

export function displayedSource(root: HTMLElement, lines: readonly string[]) {
  const cells = root.querySelectorAll('code.file-viewer-text');
  return cells.length > 0 && Array.from(cells, el => el.textContent).join('\n') === lines.join('\n');
}

export function selectSourceText(root: HTMLElement, lines: readonly string[]) {
  const start = cell(root, 1);
  const end = cell(root, lines.length);
  const selection = root.ownerDocument.getSelection();
  if (!selection || !start || !end || !displayedSource(root, lines)) return false;
  selection.setBaseAndExtent(start, 0, end, end.childNodes.length);
  return true;
}

// Derive the selected characters from the immutable lines. Reading the
// selection string directly can include UI or omit blank rows in WebViews.
export function sourceTextSelection(root: HTMLElement, lines: readonly string[]) {
  const selection = root.ownerDocument.getSelection();
  if (!selection || selection.isCollapsed || selection.rangeCount !== 1) return null;
  const range = selection.getRangeAt(0);
  function endpoint(node: Node, offset: number) {
    const code = (node instanceof Element ? node : node.parentElement)?.closest('code.file-viewer-text');
    const line = Number(code?.parentElement?.dataset.line);
    if (!code || cell(root, line) !== code || code.textContent !== lines[line - 1]) return null;
    const prefix = range.cloneRange();
    prefix.selectNodeContents(code);
    prefix.setEnd(node, offset);
    return { line, offset: prefix.toString().length };
  }
  const first = endpoint(range.startContainer, range.startOffset);
  const last = endpoint(range.endContainer, range.endOffset);
  if (!first || !last || first.line > last.line) return null;
  const full = first.line === 1 && !first.offset && last.line === lines.length &&
    last.offset === lines[last.line - 1].length;
  return { first, last, full };
}

type Span = NonNullable<ReturnType<typeof sourceTextSelection>>;

function selectedText(lines: readonly string[], { first, last }: Span) {
  if (first.line === last.line) return lines[first.line - 1].slice(first.offset, last.offset);
  return [lines[first.line - 1].slice(first.offset), ...lines.slice(first.line, last.line - 1),
    lines[last.line - 1].slice(0, last.offset)].join('\n');
}

function exactSourceQuote(code: HTMLElement, lines: readonly string[], span: Span, text: string) {
  const selection = code.ownerDocument.getSelection();
  if (!selection || !text.trim() || text.length > MAX_FILE_CONTEXT_CHARS * 2 ||
      Array.from(text).length > MAX_FILE_CONTEXT_CHARS) return;
  const { anchorNode, anchorOffset, focusNode, focusOffset } = selection;
  if (!anchorNode || !focusNode) return;
  const { first, last } = span;
  for (const { line, offset } of [first, last]) {
    const row = lines[line - 1];
    if (offset && offset !== row.length &&
        (graphemes ? clusterAt(graphemes.segment(row), row, offset)?.index !== offset : /[^\x00-\x7f]/.test(row))) return;
  }
  return {
    text, first: first.line, last: last.offset === 0 && last.line > first.line ? last.line - 1 : last.line,
    current: () => selection.anchorNode === anchorNode && selection.anchorOffset === anchorOffset &&
      selection.focusNode === focusNode && selection.focusOffset === focusOffset &&
      [anchorNode, focusNode].every(node => {
        const el = node instanceof Element ? node : node.parentElement;
        return el && code.contains(el) && !el.closest('[hidden], [inert], [aria-hidden="true"]') &&
          el.checkVisibility?.({ checkVisibilityCSS: true }) !== false;
      }),
  };
}

interface SelectionOptions {
  root: RefObject<HTMLDivElement | null>;
  file: WorkspaceFileContent;
  lines: readonly string[];
  blocked: boolean;
  current: () => boolean;
  quote?: (first: number, last: number, text: string) => void;
  gutter: (row: HTMLElement) => string | null;
}

export function useSourceSelection(options: SelectionOptions) {
  const { root, file, lines, blocked } = options;
  const latest = useRef(options);
  useLayoutEffect(() => { latest.current = options; });
  useLayoutEffect(() => {
    const code = root.current;
    const frame = code?.parentElement;
    if (!code || !frame) return;
    const { path, content, size, mtime_ms, truncated } = file;
    let closed = false;
    // The same displayed bytes can belong to a replacement snapshot.
    // Keep the original owner's check as well as the current one.
    let all: (() => boolean) | null = null;
    let menu = 0;
    let pressed = false;
    const available = () => !closed && !blocked && root.current === code && code.isConnected &&
      file.content === content && file.path === path && file.size === size && file.mtime_ms === mtime_ms &&
      file.truncated === truncated && !file.binary && !file.office && windowVisible() && document.hasFocus() &&
      !code.closest('[hidden], [inert], [aria-hidden="true"]') && getComputedStyle(code).visibility === 'visible' &&
      getComputedStyle(code).display !== 'none' &&
      !getContextMenuRequest() &&
      latest.current.current() && !Array.from(document.querySelectorAll('dialog[open], [aria-modal="true"]'))
        .some(dialog => !dialog.contains(code)) && frame.getBoundingClientRect().height > 0;
    const clear = () => {
      all = null;
      pressed = false;
      if (getContextMenuRequest()?.id === menu) hideContextMenu();
      menu = 0;
    };
    const select = () => {
      if (!available() || !code.contains(document.activeElement)) return;
      const owner = latest.current.current;
      all = selectSourceText(code, lines) ? owner : null;
    };
    const changed = () => {
      if (all && !sourceTextSelection(code, lines)?.full) all = null;
    };
    const down = (event: MouseEvent) => {
      pressed = true;
      if (!(event.target instanceof Node) || !code.contains(event.target)) return;
      if (event.button === 0) all = null;
      // A secondary press can otherwise clear WebKit's selection before
      // the menu has transferred keyboard focus.
      if (event.button === 2 && sourceTextSelection(code, lines)) event.preventDefault();
    };
    const up = () => { pressed = false; };
    // Edit > Select All can enter through the WebView without a keydown.
    // Both engines send a cancelable selectstart on BODY for this route.
    const nativeSelect = (event: Event) => {
      if (pressed || !event.isTrusted || !event.cancelable || event.defaultPrevented ||
          event.target !== document.body || !code.contains(document.activeElement)) return;
      event.preventDefault();
      select();
    };
    // Only an explicit Select All may recover the file's original separators
    // and final newline. Partial or incomplete selections remain native.
    const copy = (event: ClipboardEvent) => {
      // The native event may target the first token or blank-line break,
      // not the focused line button. Only permit this owner's first cell.
      if (!all || !event.isTrusted || !event.cancelable || event.defaultPrevented || !event.clipboardData ||
          !code.contains(document.activeElement) || (event.target !== document.activeElement &&
          event.target !== document.body && event.target !== document && event.target !== code &&
          !(event.target instanceof Node && cell(code, 1)?.contains(event.target))) ||
          !available() || !all() || !sourceTextSelection(code, lines)?.full || !displayedSource(code, lines)) return;
      const text = completeFileText(file, previewKindByExtension(file));
      if (!text) return;
      event.clipboardData.setData('text/plain', text);
      event.preventDefault();
    };
    function open(target: HTMLElement, point: { x: number; y: number }) {
      if (!code || !available() || !code.contains(target)) return;
      const anchor = document.activeElement instanceof HTMLElement && code.contains(document.activeElement)
        ? document.activeElement : code;
      const ready = latest.current.current;
      const selection = sourceTextSelection(code, lines);
      const gutter = () => document.getSelection()?.isCollapsed ? latest.current.gutter(target) : null;
      const exact = all?.() && selection?.full && completeFileText(file, previewKindByExtension(file));
      const value = selection ? exact || selectedText(lines, selection) : gutter();
      const quote = latest.current.quote;
      // Full Copy may include the file's final newline. A quotation
      // always stops at the displayed cursor.
      const passage = selection && quote && !truncated && value
        ? exactSourceQuote(code, lines, selection, exact ? selectedText(lines, selection) : value) : undefined;
      const sameSelection = () => {
        if (!selection) return gutter() === value;
        const now = sourceTextSelection(code, lines);
        return now && now.first.line === selection.first.line && now.first.offset === selection.first.offset &&
          now.last.line === selection.last.line && now.last.offset === selection.last.offset && (!exact || all?.());
      };
      const active = () => menu === id && available() && ready() && code.contains(target);
      const focusItem = (item: HTMLElement, options?: FocusOptions) => {
        const selection = document.getSelection();
        const { anchorNode, anchorOffset, focusNode, focusOffset } = selection ?? {};
        const keep = selection && !selection.isCollapsed && anchorNode && focusNode &&
          code.contains(anchorNode) && code.contains(focusNode);
        item.focus(options);
        if (keep && selection.isCollapsed && document.activeElement === item &&
            code.contains(anchorNode) && code.contains(focusNode)) {
          try { selection.setBaseAndExtent(anchorNode, anchorOffset!, focusNode, focusOffset!); }
          catch { /* A focus handler changed the source. Never copy a replacement selection. */ }
        }
      };
      const focus = () => { if (active()) focusItem(anchor, { preventScroll: true }); };
      const dispatch = () => document.activeElement?.closest('[data-context-menu]')?.id === 'source-selection-menu' &&
        active() && displayedSource(code, lines);
      const current = (area?: HTMLTextAreaElement) => active() && document.activeElement === (area ?? anchor) &&
        displayedSource(code, lines) && (!!area || !!sameSelection());
      const prepareSelection = () => {
        if (!value || !dispatch() || !sameSelection()) return;
        focus();
        return current() ? value : undefined;
      };
      const id = menu = showContextMenu({
        ...point, anchor, label: 'Source actions', menuId: 'source-selection-menu', testId: 'source-selection',
        textActions: { selectAll: 'source-select-all', copy: 'source-copy', nativeCopy: prepareSelection },
        width: passage ? 220 : 190, estimatedHeight: passage ? 124 : 88, restoreFocus: focus, focusItem,
        sections: [{ id: 'source', items: [
          { id: 'source-copy', label: 'Copy', icon: Copy, enabled: !!value, onSelect: async () => {
            const text = prepareSelection();
            if (!text) return;
            const ok = await copyToClipboard(text, current, anchor, { exact: true });
            if (!ok && current()) emitToast('error', 'Could not copy the selected text.');
          } },
          ...(quote && passage?.current() ? [{
            id: 'source-quote-selection', label: 'Quote selected text', icon: Quote, enabled: true,
            onSelect: () => {
              if (passage.current() && prepareSelection() && passage.current() && latest.current.quote) {
                quote(passage.first, passage.last, passage.text);
              }
            },
          }] : []),
          { id: 'source-select-all', label: 'Select all', icon: TextSelect, enabled: !!content,
            description: 'Select all displayed source text', onSelect: () => {
              if (!dispatch()) return;
              focus();
              if (active()) select();
            } },
        ] }],
      });
    }
    const context = (event: MouseEvent) => {
      if (event.defaultPrevented) return;
      event.preventDefault();
      event.stopPropagation();
      if (!event.isTrusted || !(event.target instanceof HTMLElement)) return;
      open(event.target, event.clientX || event.clientY ? { x: event.clientX, y: event.clientY } : pointFromElement(event.target));
    };
    const key = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing || event.keyCode === 229 || event.altKey ||
          event.getModifierState('AltGraph') || event.target !== document.activeElement ||
          !(event.target instanceof HTMLElement) || !code.contains(event.target)) return;
      const selectAll = !event.shiftKey && event.ctrlKey !== event.metaKey && event.key.toLowerCase() === 'a';
      const actions = !event.ctrlKey && !event.metaKey &&
        ((event.key === 'ContextMenu' && !event.shiftKey) || (event.key === 'F10' && event.shiftKey));
      if (!selectAll && !actions) return;
      event.preventDefault();
      event.stopPropagation();
      if (event.repeat || !event.isTrusted) return;
      if (selectAll) select();
      else open(event.target, pointFromElement(event.target));
    };
    const stop = watchVisibility(clear);
    code.addEventListener('keydown', key);
    code.addEventListener('contextmenu', context);
    window.addEventListener('blur', clear);
    document.addEventListener('mousedown', down, true);
    window.addEventListener('mouseup', up, true);
    window.addEventListener('pointercancel', up, true);
    document.addEventListener('selectstart', nativeSelect);
    document.addEventListener('selectionchange', changed);
    document.addEventListener('copy', copy);
    return () => {
      closed = true;
      clear();
      stop();
      code.removeEventListener('keydown', key);
      code.removeEventListener('contextmenu', context);
      window.removeEventListener('blur', clear);
      document.removeEventListener('mousedown', down, true);
      window.removeEventListener('mouseup', up, true);
      window.removeEventListener('pointercancel', up, true);
      document.removeEventListener('selectstart', nativeSelect);
      document.removeEventListener('selectionchange', changed);
      document.removeEventListener('copy', copy);
    };
  }, [root, file, lines, blocked]);
}
