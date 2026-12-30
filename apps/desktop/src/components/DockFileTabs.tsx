import { useLayoutEffect, useRef, useState, type KeyboardEvent, type MouseEvent, type RefObject } from 'react';
import { Eye, FolderTree, Pin, X } from 'lucide-react';
import { canPreviewSource, type DockRead } from '../lib/fileSnapshot';
import { filePaths } from '../lib/filePathCopy';
import {
  FILE_TAB_LIMIT, fileNumberShortcuts, fileTabFocus, fileTabNavigation, fileTabVisible, guardFileTabAction, type FileTabs,
} from '../lib/fileTabs';
import type { TreePosition } from '../lib/fileTree';
import type { EffectiveKeymap, KeymapActionId } from '../lib/keymap';

export type DockFileShortcut = (event: globalThis.KeyboardEvent, action: KeymapActionId | null) => boolean;

export interface DockFiles {
  tabs: FileTabs;
  compact: boolean;
  current: string | null;
  preview: (path: string, origin?: TreePosition) => void;
  close: (path: string) => void;
  keep?: () => void;
  keymap?: EffectiveKeymap;
  shortcut?: RefObject<DockFileShortcut | null>;
  available?: () => boolean;
}

function activate(event: MouseEvent<HTMLButtonElement>) {
  return event.button === 0 && !event.defaultPrevented && !event.altKey && !event.shiftKey &&
    !event.ctrlKey && !event.metaKey && event.currentTarget.isConnected &&
    !event.currentTarget.closest('[hidden],[inert]');
}

/** Manual activation. Focusing and moving among labels never load a file.
 * The one italic path belongs to the displayed source, never to history. */
export function DockFileTabs({ tabs, compact, current, preview, close, keep, keymap, shortcut, available }: DockFiles) {
  const strip = useRef<HTMLDivElement>(null);
  const [focus, setFocus] = useState<string | null>(null);
  const paths = tabs.paths.filter(path => filePaths(tabs.workspace, path));
  const temporary = current && !tabs.paths.includes(current) && filePaths(tabs.workspace, current) ? current : null;
  if (temporary) paths.push(temporary);
  const index = Math.max(0, paths.indexOf(focus && paths.includes(focus) ? focus : current ?? tabs.active ?? ''));
  function reveal(button: HTMLElement | undefined) {
    const root = strip.current;
    if (!button || !root) return;
    const cell = button.parentElement!;
    const left = cell.offsetLeft;
    if (left < root.scrollLeft) root.scrollLeft = left;
    else if (left + cell.offsetWidth > root.scrollLeft + root.clientWidth) {
      root.scrollLeft = left + cell.offsetWidth - root.clientWidth;
    }
  }
  function item(i: number) {
    return strip.current?.querySelectorAll<HTMLButtonElement>('.dock-file-label')[i];
  }
  useLayoutEffect(() => { reveal(item(index)); }, [index, keep, current, paths.length]);
  // Register the exact rendered list and its preview callback, including the
  // tree position captured by FilesPanel. App resolves custom sequences first.
  useLayoutEffect(() => {
    const root = strip.current;
    if (!shortcut || !keymap || !root) return;
    const handle: DockFileShortcut = (event, action) => {
      const panel = root.closest<HTMLElement>('#dock-panel-files');
      const target = event.target;
      if (!panel || !(target instanceof HTMLElement) ||
          !(root.contains(target) || (panel.matches('[data-source-snapshot], .dock-read-panel') &&
            panel.contains(target)))) return false;
      if (action === 'closeTab') {
        // The strip uses manual activation, so the focused path may differ
        // from the preview. Source code itself always owns the displayed path.
        const label = root.contains(target) && target.matches('.dock-file-label, .dock-file-close');
        const code = panel.hasAttribute('data-source-snapshot') && target.matches('.file-viewer-code');
        if (!label && !code) return false;
        event.preventDefault();
        if (shortcut.current !== handle || !fileTabFocus(target, panel) || (available && !available()) ||
            event.repeat || event.isComposing || event.keyCode === 229 || event.getModifierState('AltGraph')) return true;
        if (label && !fileTabVisible(target, root)) return true;
        const at = label ? Array.from(root.children).indexOf(target.parentElement!) : paths.indexOf(current ?? '');
        if (at >= 0 && paths[at]) remove(at);
        return true;
      }
      const navigation = fileTabNavigation(event, keymap, action, paths.length);
      if (!navigation) return false;
      if (shortcut.current !== handle || !fileTabFocus(target, panel)) return true;
      event.preventDefault();
      if (event.repeat) return true;
      const from = current && paths.includes(current) ? paths.indexOf(current) : index;
      const next = 'index' in navigation ? navigation.index : (from + navigation.delta + paths.length) % paths.length;
      const path = paths[next];
      if (path && path !== current) preview(path);
      return true;
    };
    shortcut.current = handle;
    return () => { if (shortcut.current === handle) shortcut.current = null; };
  });
  if (!paths.length) return null;
  function key(event: KeyboardEvent<HTMLButtonElement>, i: number) {
    if (event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey ||
        event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229 ||
        event.currentTarget !== document.activeElement) return;
    const next = event.key === 'Home' ? 0 : event.key === 'End' ? paths.length - 1 :
      event.key === 'ArrowLeft' ? (i + paths.length - 1) % paths.length :
        event.key === 'ArrowRight' ? (i + 1) % paths.length : null;
    if (next === null && event.key !== 'Delete' && event.key !== 'Enter' && event.key !== ' ') return;
    event.preventDefault();
    event.stopPropagation();
    if (next !== null) item(next)?.focus({ preventScroll: true });
    else if (!event.repeat) {
      if (event.key === 'Delete') remove(i);
      else preview(paths[i]!);
    }
  }
  function remove(i: number) {
    const button = item(i);
    if (button?.parentElement?.contains(document.activeElement)) {
      item(i === paths.length - 1 ? i - 1 : i + 1)?.focus({ preventScroll: true });
      if (paths.length === 1) document.getElementById('dock-tab-files')?.focus({ preventScroll: true });
    }
    close(paths[i]!);
  }

  return <div className="dock-file-tabs">
    <div className="dock-file-strip" ref={strip} role="toolbar" aria-label="Open workspace files"
      onKeyDownCapture={guardFileTabAction} onClickCapture={guardFileTabAction}
      aria-description="Use the arrow keys to choose a path, Enter to open, Delete to close.">
      {paths.map((path, i) => {
        const name = path.slice(path.lastIndexOf('/') + 1);
        const other = paths.some(p => p !== path && (p === name || p.endsWith('/' + name)));
        const action = path === current ? 'Current file' : compact || !canPreviewSource(tabs.workspace, path)
          ? 'Open in viewer' : 'Preview beside chat';
        const label = path === temporary ? 'Temporary preview' : action;
        return <div className="dock-file-tab" key={path} data-current={path === current || undefined}
          data-temporary={path === temporary || undefined}>
          <button type="button" className="dock-file-label" title={label + ' · ' + path}
            tabIndex={i === index ? 0 : -1} aria-pressed={path === current}
            aria-keyshortcuts={'Delete' + (keymap && shortcut ? fileNumberShortcuts(i, paths.length, keymap.isMac) : '')}
            aria-label={label + ' · ' + path}
            onFocus={event => { setFocus(path); reveal(event.currentTarget); }}
            onKeyDown={event => key(event, i)}
            onMouseDown={event => { if (event.button === 1) event.preventDefault(); }}
            onAuxClick={event => {
              if (event.button !== 1 || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
              event.preventDefault();
              event.stopPropagation();
              remove(i);
            }}
            onClick={event => { if (activate(event)) preview(path); }}>
            {path === temporary && <Eye size={12} aria-hidden="true" />}
            <bdi>{name}</bdi>
            {other && path !== name && <small dir="auto">{path.slice(0, -name.length - 1)}</small>}
          </button>
          <button type="button" className="icon-button dock-file-close" tabIndex={-1}
            title={'Close ' + path} aria-label={'Close ' + path} onClick={event => {
              if (activate(event)) remove(i);
            }}>
            <X size={12} aria-hidden="true" />
          </button>
        </div>;
      })}
    </div>
    {keep && <button type="button" className="button button-quiet dock-file-keep"
      title={tabs.paths.length >= FILE_TAB_LIMIT ? 'Keep this path and move an inactive tab to history' :
        'Keep this path in the open files for this chat'} onClick={event => {
        if (!activate(event)) return;
        if (strip.current?.parentElement?.contains(document.activeElement)) item(paths.length - 1)?.focus({ preventScroll: true });
        keep();
      }}><Pin size={12} aria-hidden="true" />Keep</button>}
  </div>;
}

export function DockReadPanel({ files, read, showTree, viewer }: {
  files: DockFiles; read: DockRead; showTree: () => void; viewer: () => void;
}) {
  const back = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => {
    if (document.activeElement === document.body && !document.hidden &&
        !back.current?.closest('[hidden],[inert]') && !document.querySelector('[aria-modal="true"],dialog[open]')) {
      back.current?.focus({ preventScroll: true });
    }
  }, [read]);
  return <section className="dock-panel dock-read-panel" id="dock-panel-files" role="tabpanel"
    aria-labelledby="dock-tab-files" data-dock-panel="files">
    <DockFileTabs {...files} />
    <div className="dock-read-status">
      <span role="status">{read.phase === 'loading' ? 'Reading source…' : read.phase === 'failed' ?
        'This file could not be previewed. Only complete text files up to 512 KiB and 8,192 lines can be shown here.' :
        'Choose an open file or return to the file tree.'}</span>
      <button type="button" ref={back} className="button button-quiet" onClick={showTree}>
        <FolderTree size={14} aria-hidden="true" />Show file tree</button>
      {read.phase === 'failed' && <button type="button" className="button button-quiet" onClick={viewer}>Open in viewer</button>}
    </div>
  </section>;
}
