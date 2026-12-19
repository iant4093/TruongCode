import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { WorkspaceFileContent } from '../contract';
import { splitFileLines } from '../lib/files';
import { MAX_FILE_CONTEXT_CHARS, MAX_QUOTE_DETAIL_CHARS, type QuoteDraft } from '../lib/messageQuotes';
import { getContextMenuRequest } from './ContextMenu';

export interface FileContextActions {
  onAdd: (draft: QuoteDraft) => void;
  shortcut: string;
  ariaShortcut?: string;
  matches: (event: KeyboardEvent) => boolean;
}

type SourceRange = { anchor: number; focus: number };

// Resolve line numbers from the ordered DOM range, never the clipboard text
// (which can contain gutters and omit indentation or intervening blank lines).
function selectedRange(root: HTMLElement): SourceRange | null {
  const selection = root.ownerDocument.getSelection();
  if (!selection || selection.isCollapsed || selection.rangeCount !== 1) return null;
  const range = selection.getRangeAt(0);
  function row(node: Node): number {
    const element = node instanceof Element ? node : node.parentElement;
    const code = element?.closest<HTMLElement>('.file-viewer-text');
    return code && root.contains(code) ? Number(code.parentElement?.dataset.line) : 0;
  }
  const anchor = row(range.startContainer);
  const end = row(range.endContainer);
  if (!anchor || !end) return null;
  const focus = end > anchor && range.endOffset === 0 ? end - 1 : end;
  return { anchor, focus };
}

export function FileSource({ file, context, initialLine, suspended }: {
  file: WorkspaceFileContent;
  context?: FileContextActions;
  initialLine?: number;
  suspended?: boolean;
}) {
  const root = useRef<HTMLDivElement>(null);
  const lines = useMemo(() => splitFileLines(file.content), [file.content]);
  const [selection, setSelection] = useState<SourceRange | null>(null);
  const [jump, setJump] = useState(initialLine);
  const [cursor, setCursor] = useState(initialLine && initialLine <= lines.length ? initialLine : 1);
  const previousFile = useRef(file);
  // Jump once on opening. A subsequent disk refresh or a selection must
  // never move keyboard focus back to this line or silently quote it.
  useLayoutEffect(() => {
    if (!initialLine) return;
    const row = root.current?.querySelector<HTMLElement>('[data-line="' + initialLine + '"]');
    if (!row) return;
    row.scrollIntoView?.({ block: 'center', inline: 'nearest' });
    (row.querySelector('button') ?? row).focus({ preventScroll: true });
  }, []);
  const start = selection ? Math.min(selection.anchor, selection.focus) : 0;
  const end = selection ? Math.max(selection.anchor, selection.focus) : 0;
  const label = start === end ? String(start) : start + '–' + end;
  const text = selection ? lines.slice(start - 1, end).join('\n') : '';
  const problem = !selection ? null
    : file.truncated && end === lines.length && !file.content.endsWith('\n')
      ? 'The last line is incomplete. Select earlier lines.'
      : !text.trim() ? 'Select lines containing text.'
      : Array.from(text).length > MAX_FILE_CONTEXT_CHARS ? 'Select up to 12,000 characters.'
      : null;
  const interactive = context !== undefined;
  const canAdd = Boolean(interactive && selection && !problem);

  // A refreshed file may have different line numbering. Never silently quote
  // a new range under a selection made against an older snapshot.
  useEffect(() => {
    const previous = previousFile.current;
    previousFile.current = file;
    if (previous.path === file.path && previous.content === file.content) return;
    setJump(undefined);
    setSelection(null);
    setCursor(1);
  }, [file.path, file.content]);

  useEffect(() => {
    if (!interactive || suspended) return;
    const change = () => {
      if (!root.current) return;
      const next = selectedRange(root.current);
      if (next) {
        setSelection((old) =>
          old?.anchor === next.anchor && old.focus === next.focus ? old : next,
        );
        setCursor(next.focus);
      }
    };
    document.addEventListener('selectionchange', change);
    return () => document.removeEventListener('selectionchange', change);
  }, [interactive, suspended]);

  // App also renders while the agent streams. Reuse the source rows until
  // a line or selection changes, even if the toolbar callbacks are replaced.
  const rows = useMemo(() => {
    function select(line: number, extend: boolean) {
      setSelection({ anchor: extend ? selection?.anchor ?? cursor : line, focus: line });
      setCursor(line);
    }
    return lines.map((line, index) => {
      const number = index + 1;
      const selected = start <= number && number <= end;
      return (
        <div className="file-viewer-line" key={number} data-line={number} data-selected={selected || undefined}
          data-jump={jump === number && !selection || undefined} tabIndex={jump === number && !interactive ? -1 : undefined}>
          {interactive ? (
            <button
              type="button"
              className="file-viewer-ln"
              title="Select line · Shift-click to extend"
              aria-label={'Select line ' + number}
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
          <code className="file-viewer-text">{line}</code>
        </div>
      );
    });
  }, [lines, interactive, cursor, selection, start, end, jump]);

  function add() {
    if (!canAdd || !context) return;
    const range = ':' + start + (end === start ? '' : '-' + end);
    const name = Array.from(file.path);
    const space = MAX_QUOTE_DETAIL_CHARS - range.length;
    const path = name.length > space ? '…' + name.slice(1 - space).join('') : file.path;
    context.onAdd({ role: 'file', detail: path + range, text, turnId: '', messageId: null });
  }

  useEffect(() => {
    if (!context || !canAdd || suspended) return;
    function onKey(event: KeyboardEvent) {
      if (event.isComposing || event.defaultPrevented || event.repeat ||
          getContextMenuRequest() || !context?.matches(event)) return;
      event.preventDefault();
      event.stopPropagation();
      add();
    }
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  });

  return (
    <>
      {jump !== undefined && jump > lines.length && (
        <div className="file-viewer-notice" role="status">
          Line {jump} is outside {file.truncated ? 'this preview' : 'this file'} ({lines.length} lines).
        </div>
      )}
      <div className="file-viewer-code-wrap">
        <div ref={root} className="file-viewer-code" role="region" aria-label={'Contents of ' + file.path}
          tabIndex={0} onMouseDown={(event) => {
            if ((event.target as Element).closest('.file-viewer-text')) setSelection(null);
          }}>
          {rows}
        </div>
      </div>
      {context && (
        <div className="file-context-bar">
          <span role="status">
            {problem ?? (selection ? (start === end ? 'Line ' : 'Lines ') + label : 'Select text or Shift-click line numbers')}
          </span>
          <button className="button button-quiet" type="button" disabled={!canAdd}
            aria-keyshortcuts={context.ariaShortcut} onClick={add}>
            Add to chat {context.shortcut && <kbd>{context.shortcut}</kbd>}
          </button>
        </div>
      )}
    </>
  );
}
