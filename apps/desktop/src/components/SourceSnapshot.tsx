import { useLayoutEffect, useMemo, useRef, useState, type RefObject } from 'react';
import { FolderTree, Hash, Maximize2, WrapText, X } from 'lucide-react';
import { requestedSnapshotLine, snapshotLine, snapshotLineCount, type FileSnapshot, type SnapshotSelection } from '../lib/fileSnapshot';
import { matchesFixedFindNext, matchesFixedFindPrevious, type EffectiveKeymap } from '../lib/keymap';
import { windowVisible } from '../lib/visibility';
import { getContextMenuRequest } from './ContextMenu';
import { FileSource, keepSourceSelection, selectedSourceRange } from './FileSource';
import { fileWrapLabel } from '../lib/fileWrap';
import { DockFileTabs, type DockFiles } from './DockFileTabs';
import { FileFindBar, FileFindButton, useFileFind } from './FileFindBar';
import type { OutlineJump } from './FileOutline';

export interface SnapshotFindHandle {
  snapshot: FileSnapshot;
  open: boolean;
  focus: () => void;
  step: (delta: -1 | 1) => void;
}

export interface SnapshotProps {
  files?: DockFiles;
  belowReview?: boolean;
  snapshot: FileSnapshot;
  wrapLines: boolean;
  onWrapLinesChange: (enabled: boolean) => void;
  keymap: EffectiveKeymap;
  findRef: RefObject<SnapshotFindHandle | null>;
  active: () => boolean;
  showTree: () => void;
  reopen: (line: number, selection?: SnapshotSelection) => void;
}

/** Inert text only. A wide Files dock can retain its own tree. The live
 * viewer, including its stat poll and quote actions, stays unmounted. */
export function SourceSnapshot({ snapshot, files, keymap, findRef, active, showTree, reopen, belowReview,
  wrapLines: wrap, onWrapLinesChange }: SnapshotProps) {
  const panel = useRef<HTMLElement>(null);
  const opener = useRef<HTMLButtonElement>(null);
  const [line, setLine] = useState<string | null>(null);
  const [jump, setJump] = useState<OutlineJump>();
  const number = useRef<HTMLInputElement>(null);
  const lineButton = useRef<HTMLButtonElement>(null);
  const composing = useRef(false);
  const total = useMemo(() => snapshotLineCount(snapshot.file.content), [snapshot]);
  const target = line !== null ? requestedSnapshotLine(line, total) : null;
  function current() {
    return !!panel.current?.isConnected && active() && windowVisible() &&
      !panel.current.closest('[hidden], [inert]') && !getContextMenuRequest() &&
      !document.querySelector('[aria-modal="true"], dialog[open]');
  }
  const find = useFileFind(snapshot.file, {
    keymap, current, text: () => panel.current?.querySelector<HTMLElement>('.file-viewer-code') ?? null,
  });
  const editing = line !== null && !find.open;
  useLayoutEffect(() => {
    const handle = { snapshot, open: find.open, focus: find.focus, step: find.step };
    findRef.current = handle;
    return () => { if (findRef.current === handle) findRef.current = null; };
  });
  useLayoutEffect(() => {
    if (find.open) setLine(null);
    if (!editing) {
      composing.current = false;
      return;
    }
    if (!current()) return;
    number.current?.focus({ preventScroll: true });
    number.current?.select();
  }, [editing, find.open]);
  useLayoutEffect(() => { if (jump) setJump(undefined); }, [jump]);
  function cancelLine() {
    if (!current()) return;
    setLine(null);
    lineButton.current?.focus({ preventScroll: true });
  }
  function goToLine() {
    if (target === null || !editing || !current() || composing.current) return;
    setLine(null);
    setJump({ file: snapshot.file, line: target, column: 1, current, clearSelection: true });
  }
  useLayoutEffect(() => {
    if (current() && document.activeElement === document.body) {
      panel.current?.querySelector<HTMLElement>('.file-viewer-code')?.focus({ preventScroll: true });
    }
  }, [snapshot]);

  return <section ref={panel} className="dock-panel source-snapshot" id="dock-panel-files"
    role={belowReview ? 'region' : 'tabpanel'} aria-label={belowReview ? 'Source snapshot' : undefined}
    aria-labelledby={belowReview ? undefined : 'dock-tab-files'} data-dock-panel="files" data-source-snapshot
    onKeyDown={event => {
      const key = event.nativeEvent;
      if (event.defaultPrevented || composing.current || key.isComposing || key.keyCode === 229 ||
          event.getModifierState('AltGraph') || event.target !== document.activeElement || !current()) return;
      // WebKit can erase the selection before the previous button receives
      // focus. Preserve just this direct Shift+Tab from the source to Open.
      if (key.key === 'Tab' && key.shiftKey && !key.altKey && !key.ctrlKey && !key.metaKey &&
          !editing && !find.open && opener.current && event.target instanceof HTMLElement &&
          event.target.classList.contains('file-viewer-code') && selectedSourceRange(event.target)) {
        const selection = event.target.ownerDocument.getSelection();
        if (selection?.anchorNode && selection.focusNode) {
          const { anchorNode, anchorOffset, focusNode, focusOffset } = selection;
          event.preventDefault();
          event.stopPropagation();
          opener.current.focus();
          if (selection.isCollapsed && event.target.contains(anchorNode) && event.target.contains(focusNode)) {
            try { selection.setBaseAndExtent(anchorNode, anchorOffset, focusNode, focusOffset); }
            catch { /* A repaint may have replaced the selected text. Keep the normal viewport fallback. */ }
          }
          return;
        }
      }
      // Native animated paging can keep moving for several frames after
      // Find or a line jump takes over, scrolling the new match offscreen.
      if ((key.key === 'PageDown' || key.key === 'PageUp') &&
          !key.altKey && !key.ctrlKey && !key.metaKey && !key.shiftKey &&
          event.target instanceof HTMLElement && event.target.closest('.file-viewer-code')) {
        const scroll = event.target.closest<HTMLElement>('.file-viewer-code-wrap');
        if (scroll && scroll.clientHeight > 0) {
          event.preventDefault();
          event.stopPropagation();
          scroll.scrollTop += (key.key === 'PageDown' ? 1 : -1) * Math.max(1, scroll.clientHeight - 24);
          return;
        }
      }
      if (editing && (key.key === 'Escape' || matchesFixedFindNext(key, keymap.isMac) ||
          matchesFixedFindPrevious(key, keymap.isMac))) {
        event.preventDefault();
        event.stopPropagation();
        if (key.key === 'Escape' && !key.repeat) cancelLine();
      } else if (find.handleKey(key)) {
        event.preventDefault();
        event.stopPropagation();
      }
    }}>
    {!belowReview && files && <DockFileTabs {...files} />}
    <header className="source-snapshot-tools">
      {!belowReview && <button type="button" className="icon-button" aria-label="Show file tree"
        title="Return to the full file tree"
        onClick={() => { if (current()) showTree(); }}><FolderTree size={15} aria-hidden="true" /></button>}
      <div className="source-snapshot-title">
        <strong className="mono" dir="auto" title={snapshot.file.path}>{snapshot.file.path}</strong>
        <span>Read-only snapshot</span>
      </div>
      <FileFindButton find={find} />
      <button type="button" className="icon-button" ref={lineButton} aria-label="Go to line"
        title="Go to line" aria-expanded={editing} onClick={() => {
          if (!current() || !panel.current) return;
          if (editing) return cancelLine();
          const visible = snapshotLine(panel.current);
          if (visible === null) return;
          find.dismiss();
          setLine(String(visible));
        }}><Hash size={15} aria-hidden="true" /></button>
      <button type="button" className="icon-button" aria-label="Wrap snapshot lines" aria-pressed={wrap}
        aria-description={fileWrapLabel(snapshot.file.path)} onMouseDown={keepSourceSelection}
        title={fileWrapLabel(snapshot.file.path, wrap)}
        onClick={() => { if (current()) onWrapLinesChange(!wrap); }}>
        <WrapText size={15} aria-hidden="true" />
      </button>
      <button type="button" className="icon-button" ref={opener} aria-label="Open current file" title="Open current file in the viewer"
        onMouseDown={keepSourceSelection}
        onClick={() => {
          if (!current() || !panel.current) return;
          const line = snapshotLine(panel.current);
          if (line === null) return;
          const root = panel.current.querySelector<HTMLElement>('.file-viewer-code');
          const selected = root && selectedSourceRange(root);
          if (selected) reopen(line, { snapshot, first: selected.anchor, last: selected.focus });
          else reopen(line);
        }}><Maximize2 size={14} aria-hidden="true" /></button>
    </header>
    <FileFindBar find={find} />
    {editing && <div className="source-line-jump" role="group" aria-label="Go to source line">
      <label>Line
        <input ref={number} type="text" inputMode="numeric" spellCheck={false} autoComplete="off"
          aria-label="Source line" aria-invalid={target === null} aria-description={'Enter a line from 1 to ' + total}
          value={line} onChange={event => setLine(event.target.value.length <= 16 ? event.target.value : '')}
          onCompositionStart={() => { composing.current = true; }}
          onCompositionEnd={() => { composing.current = false; }}
          onBlur={() => { composing.current = false; }}
          onPaste={event => {
            if (!/^[0-9]{1,4}$/.test(event.clipboardData.getData('text/plain'))) {
              event.preventDefault();
              setLine('');
            }
          }}
          onKeyDown={event => {
            if (event.nativeEvent.isComposing || event.keyCode === 229 || composing.current ||
                event.getModifierState('AltGraph')) { event.stopPropagation(); return; }
            if (event.key !== 'Enter') return;
            event.preventDefault();
            event.stopPropagation();
            if (!event.repeat && !event.shiftKey && !event.ctrlKey && !event.metaKey && !event.altKey) goToLine();
          }} />
      </label>
      <span>of {total}</span>
      <button type="button" className="button button-quiet" disabled={target === null} onClick={goToLine}>Go</button>
      <button type="button" className="icon-button" aria-label="Cancel line jump" onClick={cancelLine}>
        <X size={14} aria-hidden="true" /></button>
    </div>}
    <FileSource file={snapshot.file} wrapLines={wrap} initialLine={snapshot.line} passiveJump
      find={find.position} symbolJump={jump} currentSource={current} />
  </section>;
}
