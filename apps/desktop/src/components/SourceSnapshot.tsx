import { useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { FolderTree, Maximize2, WrapText } from 'lucide-react';
import { snapshotLine, type FileSnapshot, type SnapshotSelection } from '../lib/fileSnapshot';
import type { EffectiveKeymap } from '../lib/keymap';
import { windowVisible } from '../lib/visibility';
import { getContextMenuRequest } from './ContextMenu';
import { FileSource, keepSourceSelection, selectedSourceRange } from './FileSource';
import { fileWrapLabel } from '../lib/fileWrap';
import { DockFileTabs, type DockFiles } from './DockFileTabs';
import { FileFindBar, FileFindButton, useFileFind } from './FileFindBar';
import { useSourceLineJump } from './SourceLineJump';
import type { OutlineJump } from './FileOutline';
import type { SourcePoint } from '../lib/sourceJumpHistory';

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
  const captureLocation = useRef<() => SourcePoint | undefined>(null);
  const [jump, setJump] = useState<OutlineJump>();
  function current() {
    return !!panel.current?.isConnected && active() && windowVisible() &&
      !panel.current.closest('[hidden], [inert]') && !getContextMenuRequest() &&
      !document.querySelector('[aria-modal="true"], dialog[open]');
  }
  const find = useFileFind(snapshot.file, {
    keymap, current, text: () => panel.current?.querySelector<HTMLElement>('.file-viewer-code') ?? null,
  });
  const lineJump = useSourceLineJump({
    panel, owner: snapshot, file: snapshot.file, snapshot: true, current, find, jump: setJump,
  });
  useLayoutEffect(() => {
    const handle = { snapshot, open: find.open, focus: find.focus, step: find.step };
    findRef.current = handle;
    return () => { if (findRef.current === handle) findRef.current = null; };
  });
  useLayoutEffect(() => { if (jump) setJump(undefined); }, [jump]);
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
      if (event.defaultPrevented || key.isComposing || key.keyCode === 229 ||
          event.getModifierState('AltGraph') || event.target !== document.activeElement || !current()) return;
      if (lineJump.handleKey(key)) return;
      // WebKit can erase the selection before the previous button receives
      // focus. Preserve just this direct Shift+Tab from the source to Open.
      if (key.key === 'Tab' && key.shiftKey && !key.altKey && !key.ctrlKey && !key.metaKey &&
          !lineJump.editing && !find.open && opener.current && event.target instanceof HTMLElement &&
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
      if (find.handleKey(key)) {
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
      {lineJump.button}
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
          if (selected) return reopen(line, { snapshot, first: selected.anchor, last: selected.focus });
          const point = captureLocation.current?.();
          // Keep the ordinary viewport fallback separate. Only a fresh,
          // matching read may carry the more precise destination.
          if (point) reopen(line, {
            snapshot, first: point.line, last: point.endLine ?? point.line, column: point.column,
          });
          else reopen(line);
        }}><Maximize2 size={14} aria-hidden="true" /></button>
    </header>
    <FileFindBar find={find} />
    {lineJump.field}
    <FileSource file={snapshot.file} wrapLines={wrap} initialLine={snapshot.line} passiveJump
      initialColumn={snapshot.column} initialEndLine={snapshot.endLine} captureLocation={captureLocation}
      find={find.position} symbolJump={jump} currentSource={current} />
  </section>;
}
