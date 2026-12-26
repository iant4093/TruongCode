import { useLayoutEffect, useRef, useState } from 'react';
import { FolderTree, Maximize2, WrapText } from 'lucide-react';
import { snapshotLine, type FileSnapshot } from '../lib/fileSnapshot';
import { windowVisible } from '../lib/visibility';
import { getContextMenuRequest } from './ContextMenu';
import { FileSource } from './FileSource';

export interface SnapshotProps {
  snapshot: FileSnapshot;
  showTree: () => void;
  reopen: (line: number) => void;
}

/** Inert text only. The tree and the live viewer (including its stat poll,
 * definition shortcuts and quote actions) are both unmounted while reading. */
export function SourceSnapshot({ snapshot, showTree, reopen }: SnapshotProps) {
  const panel = useRef<HTMLElement>(null);
  const [wrap, setWrap] = useState(true);
  function current() {
    return panel.current?.isConnected && windowVisible() &&
      !panel.current.closest('[hidden], [inert]') && !getContextMenuRequest() &&
      !document.querySelector('[aria-modal="true"], dialog[open]');
  }
  useLayoutEffect(() => {
    if (current() && document.activeElement === document.body) {
      panel.current?.querySelector<HTMLElement>('.file-viewer-code')?.focus({ preventScroll: true });
    }
  }, [snapshot]);

  return <section ref={panel} className="dock-panel source-snapshot" id="dock-panel-files" role="tabpanel"
    aria-labelledby="dock-tab-files" data-dock-panel="files" data-source-snapshot>
    <header className="source-snapshot-tools">
      <button type="button" className="icon-button" aria-label="Show file tree" title="Show file tree"
        onClick={() => { if (current()) showTree(); }}><FolderTree size={15} aria-hidden="true" /></button>
      <div className="source-snapshot-title">
        <strong className="mono" dir="auto" title={snapshot.file.path}>{snapshot.file.path}</strong>
        <span>Read-only snapshot</span>
      </div>
      <button type="button" className="icon-button" aria-label="Wrap snapshot lines" aria-pressed={wrap}
        title={wrap ? 'Stop wrapping lines' : 'Wrap lines'} onClick={() => { if (current()) setWrap(!wrap); }}>
        <WrapText size={15} aria-hidden="true" />
      </button>
      <button type="button" className="icon-button" aria-label="Open current file" title="Open current file in the viewer"
        onClick={() => {
          if (!current() || !panel.current) return;
          const line = snapshotLine(panel.current);
          if (line !== null) reopen(line);
        }}><Maximize2 size={14} aria-hidden="true" /></button>
    </header>
    <FileSource file={snapshot.file} wrapLines={wrap} initialLine={snapshot.line} passiveJump />
  </section>;
}
